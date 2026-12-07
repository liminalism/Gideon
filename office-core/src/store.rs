//! The office layer's `SQLite` store.
//!
//! The only module in this crate that touches a database, following the
//! evidence kernel's store discipline exactly: strict tables, numbered
//! idempotent migrations behind a version stamp, `prepare_cached` on every
//! query, and append-only trails wherever authorship matters.
//!
//! It has no connection to the evidence database and no way to open one. That
//! is what makes the privileged boundary structural: advocacy items,
//! annotations and decision briefs are not filtered out of these reads, they
//! are unreachable from this crate.

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use crate::authoring::{
    CHARGE_TEMPLATE_PACK_SCHEMA, CHECKLIST_PACK_SCHEMA, ChargeTemplateEntry, ChargeTemplatePack,
    ChecklistStageEntry, ChecklistStageItemEntry, ChecklistStagePack, MatterResolutionDraft,
    ProposedAppearance, ProposedAssignment, ProposedChargeTemplate, ProposedChecklistItem,
    ProposedClient, ProposedClientContact, ProposedCountDisposition, ProposedCourt,
    ProposedDeadline, ProposedIdentityLinkDecision, ProposedJudgment, ProposedMatter, ProposedNote,
    ProposedUser,
};
use crate::civil_date::{CivilDate, require_time};
use crate::error::{Error, Result};
use crate::model::{
    AssignmentRole, ChecklistItemStatus, ClientField, ContactKind, CustodyState, IdentityLinkState,
    MatterField, MatterLinkRelation, MatterStatus, MentionTag, NoteKind, NoteScope, OfferState,
    Sex,
};
use crate::views::{
    AlertRow, AppearanceSummary, ChargeTemplateElementRow, ChargeTemplateView,
    ChecklistStageItemTemplateRow, ChecklistStageTemplateView, CitationRow, ClientContactRow,
    ClientProfile, CountDispositionRow, CrossDbOperation, CustodyCreditComparison,
    CustodyPeriodRow, DeadlineRow, DocketDay, DocketEntry, DocketMatterLine, JudgmentView,
    LogEntry, MatterAssignmentRow, MatterChecklistItemRow, MatterLinkRow, MatterProfile,
    MatterSummary, MentionTriageRow, NoteEntry, NoteHistory, OfficeSearchHit, PossiblePerson,
    ResolutionResult, UpcomingDeadlines,
};

/// Number of migrations applied by [`OfficeStore::migrate`].
///
/// Recorded in `PRAGMA user_version` so an already-current database can skip
/// re-executing the whole schema on every open. The migrations stay additive
/// and re-runnable regardless: a database at any earlier version — including
/// one written before this stamp existed, which reads as zero — runs all of
/// them again.
const SCHEMA_VERSION: i64 = 11;

/// Prepared statements held per connection.
///
/// The docket read models run the same handful of queries once per setting, so
/// the cache has to be large enough to hold the whole working set; an LRU too
/// small recompiles on every call and costs more than no cache at all.
const STATEMENT_CACHE_CAPACITY: usize = 64;

/// A local `SQLite` office store.
///
/// Foreign keys are enabled for every connection. Nothing in this schema holds
/// evidence: the single reference across the boundary is a matter's
/// `evidence_case_id`, a bare identifier with no foreign key.
pub struct OfficeStore {
    connection: Connection,
}

impl OfficeStore {
    /// Opens or creates an office store and applies all embedded migrations.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let connection = Connection::open(path)?;
        Self::from_connection(connection)
    }

    /// Internal connection accessor for sibling store modules.
    pub(crate) const fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Creates a temporary in-memory store, primarily for fixtures and tests.
    pub fn in_memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(connection: Connection) -> Result<Self> {
        connection.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             PRAGMA temp_store = MEMORY;",
        )?;
        connection.set_prepared_statement_cache_capacity(STATEMENT_CACHE_CAPACITY);

        let applied: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if applied < SCHEMA_VERSION {
            Self::migrate(&connection)?;
            connection.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
        }
        Ok(Self { connection })
    }

    /// Applies every migration in order.
    ///
    /// Each one is additive and re-runnable, so this is safe to execute against
    /// a database at any earlier version.
    fn migrate(connection: &Connection) -> Result<()> {
        connection.execute_batch(include_str!("../migrations/0001_office_core.sql"))?;
        connection.execute_batch(include_str!("../migrations/0002_calendar.sql"))?;
        connection.execute_batch(include_str!("../migrations/0003_notes.sql"))?;
        connection.execute_batch(include_str!("../migrations/0004_identity_links.sql"))?;
        connection.execute_batch(include_str!("../migrations/0005_search.sql"))?;
        // Retrofitted onto an existing table, so nullable by necessity:
        // SQLite cannot add a NOT NULL or a CHECK to a table that already has
        // rows. 0006 enforces the vocabulary forward with triggers instead.
        Self::add_column_if_missing(connection, "clients", "sex", "TEXT")?;
        Self::add_column_if_missing(connection, "clients", "preferred_language", "TEXT")?;
        connection.execute_batch(include_str!("../migrations/0006_client_demographics.sql"))?;
        // The client sheet. Same retrofit, same reason: nullable columns whose
        // shape 0007 enforces forward. Notes can never be updated, so a note
        // written before these two columns existed keeps them empty for good.
        for (table, column) in [
            ("clients", "location"),
            ("clients", "uncharged"),
            ("clients", "history"),
            ("matters", "bond"),
            ("matters", "facts_summary"),
            ("matters", "disposition"),
            ("matters", "disposed_on"),
            ("notes", "kind"),
            ("notes", "occurred_on"),
        ] {
            Self::add_column_if_missing(connection, table, column, "TEXT")?;
        }
        connection.execute_batch(include_str!("../migrations/0007_client_sheet.sql"))?;
        Self::migrate_resolution_tables(connection)?;
        connection.execute_batch(include_str!("../migrations/0008_resolution.sql"))?;
        for (table, column) in [
            ("count_dispositions", "evidence_charge_id"),
            ("matter_links", "appellate_court_number"),
            ("matter_links", "record_transmitted_on"),
        ] {
            Self::add_column_if_missing(connection, table, column, "TEXT")?;
        }
        connection.execute_batch(include_str!(
            "../migrations/0009_templates_and_checklists.sql"
        ))?;
        connection.execute_batch(include_str!("../migrations/0010_cross_db_journal.sql"))?;
        connection.execute_batch(include_str!("../migrations/0011_case_documents.sql"))?;
        Ok(())
    }

    /// Idempotently widens CHECK constraints on `matters.status` and
    /// `matter_links.relation` using SQLite's table-rebuild procedure.
    fn migrate_resolution_tables(connection: &Connection) -> Result<()> {
        let matters_sql: Option<String> = connection
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'matters'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if matters_sql
            .as_deref()
            .is_some_and(|sql| !sql.contains("'on_appeal'"))
        {
            connection.execute_batch(
                "PRAGMA foreign_keys = OFF;
                 PRAGMA legacy_alter_table = ON;
                 CREATE TABLE matters_0008 (
                     id TEXT PRIMARY KEY,
                     client_id TEXT NOT NULL REFERENCES clients(id),
                     caption TEXT NOT NULL CHECK(length(trim(caption)) > 0),
                     court_number TEXT,
                     court_id TEXT,
                     status TEXT NOT NULL DEFAULT 'open'
                       CHECK(status IN ('open','pending_appointment','diversion_supervision',
                                        'post_conviction','on_appeal','closed','transferred','withdrawn')),
                     custody_state TEXT NOT NULL DEFAULT 'unknown'
                       CHECK(custody_state IN ('unknown','out','in_custody','released_on_bond','detained_hold')),
                     offer_state TEXT NOT NULL DEFAULT 'none'
                       CHECK(offer_state IN ('none','extended','under_advisement','rejected','accepted','expired')),
                     offer_summary TEXT,
                     charge_summary TEXT,
                     opened_on TEXT
                       CHECK(opened_on IS NULL OR opened_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
                     last_contact_on TEXT
                       CHECK(last_contact_on IS NULL OR last_contact_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
                     evidence_case_id TEXT,
                     author_user_id TEXT NOT NULL REFERENCES users(id),
                     created_at TEXT NOT NULL DEFAULT (datetime('now')),
                     bond TEXT,
                     facts_summary TEXT,
                     disposition TEXT,
                     disposed_on TEXT
                       CHECK(disposed_on IS NULL OR disposed_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]')
                 ) STRICT;
                 INSERT INTO matters_0008 (
                     id, client_id, caption, court_number, court_id, status, custody_state,
                     offer_state, offer_summary, charge_summary, opened_on, last_contact_on,
                     evidence_case_id, author_user_id, created_at, bond, facts_summary,
                     disposition, disposed_on
                 )
                 SELECT
                     id, client_id, caption, court_number, court_id, status, custody_state,
                     offer_state, offer_summary, charge_summary, opened_on, last_contact_on,
                     evidence_case_id, author_user_id, created_at, bond, facts_summary,
                     disposition, disposed_on
                 FROM matters;
                 DROP TABLE matters;
                 ALTER TABLE matters_0008 RENAME TO matters;
                 CREATE INDEX IF NOT EXISTS idx_matters_client ON matters(client_id);
                 CREATE INDEX IF NOT EXISTS idx_matters_open ON matters(status) WHERE status <> 'closed';
                 CREATE INDEX IF NOT EXISTS idx_matters_evidence_case
                   ON matters(evidence_case_id) WHERE evidence_case_id IS NOT NULL;
                 PRAGMA legacy_alter_table = OFF;
                 PRAGMA foreign_keys = ON;",
            )?;
        }

        let links_sql: Option<String> = connection
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'matter_links'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if links_sql
            .as_deref()
            .is_some_and(|sql| !sql.contains("'appeal_of'"))
        {
            connection.execute_batch(
                "PRAGMA foreign_keys = OFF;
                 CREATE TABLE matter_links_0008 (
                     id TEXT PRIMARY KEY,
                     matter_id TEXT NOT NULL REFERENCES matters(id) ON DELETE CASCADE,
                     related_matter_id TEXT NOT NULL REFERENCES matters(id) ON DELETE CASCADE,
                     relation TEXT NOT NULL DEFAULT 'related'
                       CHECK(relation IN ('related','consolidated','probation_violation','companion',
                                          'refiled','appeal_of','remanded_from','post_conviction_of')),
                     CHECK(matter_id <> related_matter_id),
                     UNIQUE(matter_id, related_matter_id)
                 ) STRICT;
                 INSERT INTO matter_links_0008 (id, matter_id, related_matter_id, relation)
                 SELECT id, matter_id, related_matter_id, relation FROM matter_links;
                 DROP TABLE matter_links;
                 ALTER TABLE matter_links_0008 RENAME TO matter_links;
                 CREATE INDEX IF NOT EXISTS idx_matter_links_matter ON matter_links(matter_id);
                 CREATE INDEX IF NOT EXISTS idx_matter_links_related ON matter_links(related_matter_id);
                 PRAGMA foreign_keys = ON;",
            )?;
        }
        Ok(())
    }

    /// Adds a column only when it is absent, so migrations stay re-runnable.
    ///
    /// `SQLite` has no `IF NOT EXISTS` form of `ALTER TABLE ADD COLUMN` and
    /// cannot retrofit a `NOT NULL` constraint, so a column added this way is
    /// nullable and its guarantee is enforced forward by a trigger. Prefer a
    /// new table over this when the choice exists. First used at schema v6,
    /// which retrofits the two demographic columns onto `clients`.
    fn add_column_if_missing(
        connection: &Connection,
        table: &str,
        column: &str,
        definition: &str,
    ) -> Result<()> {
        let present = connection
            .query_row(
                "SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2",
                params![table, column],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !present {
            connection.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} {definition}"
            ))?;
        }
        Ok(())
    }

    /// Today's local date, in the stored `YYYY-MM-DD` form.
    pub fn today(&self) -> Result<String> {
        Ok(crate::civil_date::today(&self.connection)?)
    }

    // ----- helpers ---------------------------------------------------------

    /// Runs a query expected to match at most one row, through the cache.
    fn query_one<T, P, F>(&self, sql: &str, parameters: P, map: F) -> Result<Option<T>>
    where
        P: rusqlite::Params,
        F: FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    {
        self.connection
            .prepare_cached(sql)?
            .query_row(parameters, map)
            .optional()
            .map_err(Into::into)
    }

    /// Answers whether a row matching the query exists.
    fn exists<P: rusqlite::Params>(&self, sql: &str, parameters: P) -> Result<bool> {
        Ok(self.query_one(sql, parameters, |_| Ok(()))?.is_some())
    }

    fn require_user(&self, user_id: &str) -> Result<String> {
        self.query_one(
            "SELECT display_name FROM users WHERE id = ?1",
            params![user_id],
            |row| row.get(0),
        )?
        .ok_or_else(|| Error::NotFound {
            kind: "user",
            id: user_id.to_owned(),
        })
    }

    fn require_client(&self, client_id: &str) -> Result<String> {
        self.query_one(
            "SELECT display_name FROM clients WHERE id = ?1",
            params![client_id],
            |row| row.get(0),
        )?
        .ok_or_else(|| Error::NotFound {
            kind: "client",
            id: client_id.to_owned(),
        })
    }

    /// Returns the matter's owning client, which is how every cross-record
    /// write checks that it is staying inside one person's file.
    fn matter_client(&self, matter_id: &str) -> Result<String> {
        self.query_one(
            "SELECT client_id FROM matters WHERE id = ?1",
            params![matter_id],
            |row| row.get(0),
        )?
        .ok_or_else(|| Error::NotFound {
            kind: "matter",
            id: matter_id.to_owned(),
        })
    }

    fn refuse_existing(&self, kind: &'static str, table: &str, id: &str) -> Result<()> {
        if self.exists(&format!("SELECT 1 FROM {table} WHERE id = ?1"), params![id])? {
            return Err(Error::AlreadyExists {
                kind,
                id: id.to_owned(),
            });
        }
        Ok(())
    }

    // ----- users -----------------------------------------------------------

    /// Records somebody who can author office records.
    ///
    /// Enforces that a user has a name; the role vocabulary is enforced by the
    /// schema.
    pub fn create_user(&self, proposal: &ProposedUser) -> Result<String> {
        let name = require_text(&proposal.display_name, "a user must have a name")?;
        let role = require_text(&proposal.role, "a user must have a role")?;
        let id = supplied_or_generated(proposal.id.as_deref());
        self.refuse_existing("user", "users", &id)?;
        self.connection
            .prepare_cached(
                "INSERT INTO users (id, display_name, role, email) VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![id, name, role, optional(proposal.email.as_deref())])?;
        Ok(id)
    }

    /// Finds a user by the name they are known by, or records a new one.
    ///
    /// The native workspace already asks who is acting before it lets anybody
    /// write; this is how that name becomes the real identifier every office
    /// row carries, without making a person maintain a roster first.
    pub fn user_named(&self, display_name: &str, role: &str) -> Result<String> {
        let name = require_text(display_name, "a user must have a name")?;
        if let Some(id) = self.query_one(
            "SELECT id FROM users WHERE display_name = ?1",
            params![name],
            |row| row.get::<_, String>(0),
        )? {
            return Ok(id);
        }
        self.create_user(&ProposedUser {
            id: None,
            display_name: name,
            role: role.to_owned(),
            email: None,
        })
    }

    /// Lists users, active ones first, then by name.
    pub fn users(&self) -> Result<Vec<(String, String, String)>> {
        self.collect(
            "SELECT id, display_name, role FROM users ORDER BY active DESC, display_name, id",
            params![],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
    }

    // ----- clients ---------------------------------------------------------

    /// Opens a client record with its aliases and contacts.
    ///
    /// Enforces that the record names a real author, that a supplied identifier
    /// is not already taken, and that a date of birth is a real calendar date
    /// rather than merely the right shape. Nothing here merges: a client who
    /// resembles an existing one is still written, and the resemblance is a
    /// question for [`Self::possible_client_duplicates`] to raise.
    pub fn create_client(&mut self, proposal: &ProposedClient) -> Result<ClientProfile> {
        self.require_user(&proposal.author_user_id)?;
        let name = require_text(&proposal.display_name, "a client must have a name")?;
        let birth = match proposal.date_of_birth.as_deref() {
            Some(text) if !text.trim().is_empty() => {
                Some(CivilDate::require(text.trim())?.to_text())
            }
            _ => None,
        };
        let language = optional_language(proposal.preferred_language.as_deref())?;
        let id = supplied_or_generated(proposal.id.as_deref());
        self.refuse_existing("client", "clients", &id)?;

        let transaction = self.connection.transaction()?;
        transaction.execute(
            "INSERT INTO clients
                 (id, display_name, date_of_birth, sex, preferred_language, notes, author_user_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                name,
                birth,
                proposal.sex.map(Sex::as_str),
                language,
                optional(proposal.notes.as_deref()),
                proposal.author_user_id
            ],
        )?;
        for alias in &proposal.aliases {
            let alias = alias.trim();
            if alias.is_empty() {
                continue;
            }
            transaction.execute(
                "INSERT OR IGNORE INTO client_aliases (id, client_id, alias) VALUES (?1, ?2, ?3)",
                params![Uuid::now_v7().to_string(), id, alias],
            )?;
        }
        for contact in &proposal.contacts {
            insert_contact(&transaction, &id, contact)?;
        }
        transaction.commit()?;
        self.client_profile(&id)
    }

    /// Adds another name a client goes by.
    pub fn add_client_alias(&self, client_id: &str, alias: &str) -> Result<String> {
        self.require_client(client_id)?;
        let alias = require_text(alias, "an alias must say something")?;
        let id = Uuid::now_v7().to_string();
        self.connection
            .prepare_cached(
                "INSERT INTO client_aliases (id, client_id, alias) VALUES (?1, ?2, ?3)",
            )?
            .execute(params![id, client_id, alias])?;
        Ok(id)
    }

    /// Adds a way of reaching a client.
    ///
    /// A dialable value is stored twice: once as a person wrote it and once
    /// reduced to bare digits, because the search tokenizer splits punctuation
    /// and would otherwise not match an unpunctuated query.
    pub fn add_client_contact(
        &self,
        client_id: &str,
        proposal: &ProposedClientContact,
    ) -> Result<String> {
        self.require_client(client_id)?;
        insert_contact(&self.connection, client_id, proposal)
    }

    /// Everything the office knows about one person, across every matter.
    pub fn client_profile(&self, client_id: &str) -> Result<ClientProfile> {
        let row = self
            .query_one(
                "SELECT c.display_name, c.date_of_birth, c.sex, c.preferred_language, c.notes,
                        u.display_name, c.created_at, c.location, c.uncharged, c.history
                 FROM clients c JOIN users u ON u.id = c.author_user_id
                 WHERE c.id = ?1",
                params![client_id],
                |row| {
                    Ok(ClientProfile {
                        id: String::new(),
                        display_name: row.get(0)?,
                        date_of_birth: row.get(1)?,
                        sex: row.get(2)?,
                        preferred_language: row.get(3)?,
                        notes: row.get(4)?,
                        opened_by: row.get(5)?,
                        created_at: row.get(6)?,
                        location: row.get(7)?,
                        uncharged: row.get(8)?,
                        history: row.get(9)?,
                        alerts: Vec::new(),
                        aliases: Vec::new(),
                        contacts: Vec::new(),
                        matters: Vec::new(),
                        next_setting: None,
                    })
                },
            )?
            .ok_or_else(|| Error::NotFound {
                kind: "client",
                id: client_id.to_owned(),
            })?;

        let aliases = self.collect(
            "SELECT alias FROM client_aliases WHERE client_id = ?1 ORDER BY alias",
            params![client_id],
            |row| row.get(0),
        )?;
        let contacts = self.collect(
            "SELECT id, kind, value, label, is_primary FROM client_contacts
             WHERE client_id = ?1 ORDER BY is_primary DESC, kind, value",
            params![client_id],
            |row| {
                Ok(ClientContactRow {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    value: row.get(2)?,
                    label: row.get(3)?,
                    is_primary: row.get::<_, i64>(4)? == 1,
                })
            },
        )?;
        let matters = self.matter_summaries("m.client_id = ?1", params![client_id])?;
        let next_setting = self.next_setting_for_client(client_id)?;

        Ok(ClientProfile {
            id: client_id.to_owned(),
            alerts: self.alerts(client_id)?,
            aliases,
            contacts,
            matters,
            next_setting,
            ..row
        })
    }

    /// Corrects one field of a client record.
    ///
    /// A blank value clears the field, except the name, which a record cannot
    /// be without. Who opened the record, and when, are not fields: the schema
    /// refuses to change them.
    pub fn set_client_field(&self, client_id: &str, field: ClientField, value: &str) -> Result<()> {
        self.require_client(client_id)?;
        let value = match field {
            ClientField::DisplayName => Some(require_text(value, "a client must have a name")?),
            ClientField::DateOfBirth => optional_date(Some(value))?,
            ClientField::Location
            | ClientField::Uncharged
            | ClientField::History
            | ClientField::Notes => optional(Some(value)),
        };
        self.connection
            .prepare_cached(&format!(
                "UPDATE clients SET {} = ?2 WHERE id = ?1",
                field.as_str()
            ))?
            .execute(params![client_id, value])?;
        Ok(())
    }

    // ----- alerts ----------------------------------------------------------

    /// Raises an alert on a client, in the writer's own words.
    ///
    /// Not a vocabulary: [`ALERT_SUGGESTIONS`] fills in common ones, and
    /// anything else a defender needs to see first is just as valid.
    pub fn add_alert(&self, client_id: &str, text: &str, author_user_id: &str) -> Result<String> {
        self.require_user(author_user_id)?;
        self.require_client(client_id)?;
        let text = require_text(text, "an alert must say something")?;
        let id = Uuid::now_v7().to_string();
        self.connection
            .prepare_cached(
                "INSERT INTO client_alerts (id, client_id, text, author_user_id)
                 VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![id, client_id, text, author_user_id])?;
        Ok(id)
    }

    /// Clears an alert that no longer applies.
    ///
    /// The row stays, with the name of whoever cleared it and the day they
    /// did: a flag that once governed advice is part of the file.
    pub fn clear_alert(&self, alert_id: &str, cleared_by_user_id: &str) -> Result<()> {
        self.require_user(cleared_by_user_id)?;
        let cleared: Option<Option<String>> = self.query_one(
            "SELECT cleared_on FROM client_alerts WHERE id = ?1",
            params![alert_id],
            |row| row.get(0),
        )?;
        match cleared {
            None => Err(Error::NotFound {
                kind: "alert",
                id: alert_id.to_owned(),
            }),
            Some(Some(on)) => Err(Error::InvalidRecord(format!(
                "alert `{alert_id}` was already cleared on {on}"
            ))),
            Some(None) => {
                let today = self.today()?;
                self.connection
                    .prepare_cached(
                        "UPDATE client_alerts SET cleared_on = ?2, cleared_by_user_id = ?3
                         WHERE id = ?1",
                    )?
                    .execute(params![alert_id, today, cleared_by_user_id])?;
                Ok(())
            }
        }
    }

    /// A client's live alerts, oldest first.
    pub fn alerts(&self, client_id: &str) -> Result<Vec<AlertRow>> {
        self.collect(
            "SELECT a.id, a.text, u.display_name, a.created_at
             FROM client_alerts a JOIN users u ON u.id = a.author_user_id
             WHERE a.client_id = ?1 AND a.cleared_on IS NULL
             ORDER BY a.created_at, a.id",
            params![client_id],
            |row| {
                Ok(AlertRow {
                    id: row.get(0)?,
                    text: row.get(1)?,
                    raised_by: row.get(2)?,
                    raised_at: row.get(3)?,
                })
            },
        )
    }

    /// Languages the office already records, most common first, for a chooser.
    pub fn client_languages(&self) -> Result<Vec<String>> {
        self.collect(
            "SELECT preferred_language FROM clients
             WHERE preferred_language IS NOT NULL
             GROUP BY preferred_language
             ORDER BY count(*) DESC, preferred_language",
            params![],
            |row| row.get(0),
        )
    }

    /// Lists clients by name, for a chooser.
    pub fn clients(&self) -> Result<Vec<(String, String)>> {
        self.collect(
            "SELECT id, display_name FROM clients ORDER BY display_name, id",
            params![],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    }

    // ----- matters ---------------------------------------------------------

    /// Opens a matter on an existing client.
    ///
    /// Enforces a real author and a real client, and validates every date
    /// before it reaches SQL — the schema's `GLOB` guards check the shape of a
    /// date, not whether the day exists.
    pub fn open_matter(&self, proposal: &ProposedMatter) -> Result<String> {
        self.require_user(&proposal.author_user_id)?;
        self.require_client(&proposal.client_id)?;
        let caption = require_text(&proposal.caption, "a matter must have a caption")?;
        let opened_on = optional_date(proposal.opened_on.as_deref())?;
        let last_contact = optional_date(proposal.last_contact_on.as_deref())?;
        let id = supplied_or_generated(proposal.id.as_deref());
        self.refuse_existing("matter", "matters", &id)?;

        self.connection
            .prepare_cached(
                "INSERT INTO matters
                   (id, client_id, caption, court_number, court_id, status, custody_state,
                    offer_state, offer_summary, charge_summary, opened_on, last_contact_on,
                    evidence_case_id, author_user_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?
            .execute(params![
                id,
                proposal.client_id,
                caption,
                optional(proposal.court_number.as_deref()),
                optional(proposal.court_id.as_deref()),
                proposal.status.unwrap_or(MatterStatus::Open).as_str(),
                proposal
                    .custody_state
                    .unwrap_or(CustodyState::Unknown)
                    .as_str(),
                proposal.offer_state.unwrap_or(OfferState::None).as_str(),
                optional(proposal.offer_summary.as_deref()),
                optional(proposal.charge_summary.as_deref()),
                opened_on,
                last_contact,
                optional(proposal.evidence_case_id.as_deref()),
                proposal.author_user_id,
            ])?;
        Ok(id)
    }

    /// Moves a matter to another office status.
    pub fn update_matter_status(&self, matter_id: &str, status: MatterStatus) -> Result<()> {
        self.update_matter_column(matter_id, "status", status.as_str())
    }

    /// Records where the client is.
    pub fn update_custody_state(&self, matter_id: &str, custody: CustodyState) -> Result<()> {
        self.update_matter_column(matter_id, "custody_state", custody.as_str())
    }

    /// Records where negotiation stands, and the offer in the defender's words.
    pub fn update_offer_state(
        &self,
        matter_id: &str,
        offer: OfferState,
        summary: Option<&str>,
    ) -> Result<()> {
        self.matter_client(matter_id)?;
        self.connection
            .prepare_cached(
                "UPDATE matters SET offer_state = ?2, offer_summary = COALESCE(?3, offer_summary)
                 WHERE id = ?1",
            )?
            .execute(params![matter_id, offer.as_str(), optional(summary)])?;
        Ok(())
    }

    /// Records that the client was spoken to on a date.
    pub fn record_client_contact(&self, matter_id: &str, on: &str) -> Result<()> {
        let on = CivilDate::require(on)?.to_text();
        self.update_matter_column(matter_id, "last_contact_on", &on)
    }

    /// Points a matter at the kernel case holding its discovery.
    ///
    /// The identifier is stored as given and never resolved here; this crate
    /// has no connection to the evidence database.
    pub fn link_evidence_case(&self, matter_id: &str, evidence_case_id: &str) -> Result<()> {
        let case = require_text(evidence_case_id, "an evidence case must be identified")?;
        self.update_matter_column(matter_id, "evidence_case_id", &case)
    }

    fn update_matter_column(&self, matter_id: &str, column: &str, value: &str) -> Result<()> {
        self.matter_client(matter_id)?;
        self.connection
            .prepare_cached(&format!("UPDATE matters SET {column} = ?2 WHERE id = ?1"))?
            .execute(params![matter_id, value])?;
        Ok(())
    }

    /// Corrects one field of a matter.
    ///
    /// A blank value clears the field, except the caption, which a matter
    /// cannot be without. Nothing here is required to be filled in: a matter
    /// with no bond recorded is a matter nobody has written the bond on.
    pub fn set_matter_field(&self, matter_id: &str, field: MatterField, value: &str) -> Result<()> {
        self.matter_client(matter_id)?;
        let value = match field {
            MatterField::Caption => Some(require_text(value, "a matter must have a caption")?),
            MatterField::DisposedOn => optional_date(Some(value))?,
            MatterField::CourtNumber
            | MatterField::ChargeSummary
            | MatterField::Bond
            | MatterField::FactsSummary
            | MatterField::OfferSummary
            | MatterField::Disposition => optional(Some(value)),
        };
        self.connection
            .prepare_cached(&format!(
                "UPDATE matters SET {} = ?2 WHERE id = ?1",
                field.as_str()
            ))?
            .execute(params![matter_id, value])?;
        Ok(())
    }

    // ----- custody periods and credit --------------------------------------

    /// Records a stretch the client was held on a matter.
    ///
    /// `ended_on` absent means still held. Enforces real dates in order, one
    /// open period per matter, and no overlap with a period already recorded —
    /// an overlap would count the same day twice toward credit.
    pub fn open_custody_period(
        &self,
        matter_id: &str,
        began_on: &str,
        ended_on: Option<&str>,
        author_user_id: &str,
    ) -> Result<String> {
        self.require_user(author_user_id)?;
        self.matter_client(matter_id)?;
        let began = CivilDate::require(began_on.trim())?;
        let ended = match optional_date(ended_on)? {
            Some(text) => Some(CivilDate::require(&text)?),
            None => None,
        };
        if ended.is_some_and(|end| began.days_until(end) < 0) {
            return Err(Error::InvalidRecord(
                "a custody period ends on or after the day it began".to_owned(),
            ));
        }
        self.refuse_overlapping_custody(matter_id, began, ended, None)?;
        let id = Uuid::now_v7().to_string();
        self.connection
            .prepare_cached(
                "INSERT INTO custody_periods (id, matter_id, began_on, ended_on, author_user_id)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![
                id,
                matter_id,
                began.to_text(),
                ended.map(CivilDate::to_text),
                author_user_id
            ])?;
        Ok(id)
    }

    /// Records the last day of a custody period still open.
    pub fn close_custody_period(&self, period_id: &str, ended_on: &str) -> Result<()> {
        let (matter_id, began, already): (String, String, Option<String>) = self
            .query_one(
                "SELECT matter_id, began_on, ended_on FROM custody_periods WHERE id = ?1",
                params![period_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?
            .ok_or_else(|| Error::NotFound {
                kind: "custody period",
                id: period_id.to_owned(),
            })?;
        if let Some(on) = already {
            return Err(Error::InvalidRecord(format!(
                "custody period `{period_id}` already ended on {on}"
            )));
        }
        let began = CivilDate::require(&began)?;
        let ended = CivilDate::require(ended_on.trim())?;
        if began.days_until(ended) < 0 {
            return Err(Error::InvalidRecord(
                "a custody period ends on or after the day it began".to_owned(),
            ));
        }
        self.refuse_overlapping_custody(&matter_id, began, Some(ended), Some(period_id))?;
        self.connection
            .prepare_cached("UPDATE custody_periods SET ended_on = ?2 WHERE id = ?1")?
            .execute(params![period_id, ended.to_text()])?;
        Ok(())
    }

    /// Removes a custody period recorded by mistake.
    ///
    /// A period is arithmetic input, not testimony: a wrong date is corrected
    /// by removing the row and recording the right one.
    pub fn remove_custody_period(&self, period_id: &str) -> Result<()> {
        let removed = self
            .connection
            .prepare_cached("DELETE FROM custody_periods WHERE id = ?1")?
            .execute(params![period_id])?;
        if removed == 0 {
            return Err(Error::NotFound {
                kind: "custody period",
                id: period_id.to_owned(),
            });
        }
        Ok(())
    }

    fn refuse_overlapping_custody(
        &self,
        matter_id: &str,
        began: CivilDate,
        ended: Option<CivilDate>,
        except: Option<&str>,
    ) -> Result<()> {
        // An open period reaches forever for this purpose: nothing may begin
        // after it until it is closed.
        let last = ended.map_or_else(|| "9999-12-31".to_owned(), CivilDate::to_text);
        let clash = self.exists(
            "SELECT 1 FROM custody_periods
             WHERE matter_id = ?1 AND id IS NOT ?4
               AND began_on <= ?3 AND COALESCE(ended_on, '9999-12-31') >= ?2",
            params![matter_id, began.to_text(), last, except],
        )?;
        if clash {
            return Err(Error::InvalidRecord(
                "that custody period overlaps one already recorded on this matter".to_owned(),
            ));
        }
        Ok(())
    }

    /// A matter's custody periods, earliest first, each with its day count.
    fn custody_periods(&self, matter_id: &str, today: &str) -> Result<Vec<CustodyPeriodRow>> {
        let measuring = CivilDate::require(today)?;
        self.collect(
            "SELECT id, began_on, ended_on FROM custody_periods
             WHERE matter_id = ?1 ORDER BY began_on, id",
            params![matter_id],
            |row| {
                let began_on: String = row.get(1)?;
                let ended_on: Option<String> = row.get(2)?;
                Ok(CustodyPeriodRow {
                    id: row.get(0)?,
                    days: days_held(&began_on, ended_on.as_deref(), measuring),
                    began_on,
                    ended_on,
                })
            },
        )
    }

    // ----- citations -------------------------------------------------------

    /// Points a matter at a passage, or an original, in its linked case.
    ///
    /// The matter must already be linked to a case, and the citation is filed
    /// under that case. The identifiers are stored as given and never resolved
    /// here. Citing the same thing twice is the same citation.
    pub fn cite(
        &self,
        matter_id: &str,
        node_kind: &str,
        node_id: &str,
        author_user_id: &str,
    ) -> Result<String> {
        self.require_user(author_user_id)?;
        self.matter_client(matter_id)?;
        let node = require_text(node_id, "a citation must name what it cites")?;
        if !matches!(node_kind, "content" | "source") {
            return Err(Error::InvalidRecord(
                "a matter cites a passage or an original, nothing else".to_owned(),
            ));
        }
        let case: Option<String> = self
            .query_one(
                "SELECT evidence_case_id FROM matters WHERE id = ?1",
                params![matter_id],
                |row| row.get(0),
            )?
            .flatten();
        let Some(case) = case else {
            return Err(Error::InvalidRecord(
                "a matter with no linked case has nothing to cite".to_owned(),
            ));
        };
        if let Some(existing) = self.query_one(
            "SELECT id FROM matter_citations
             WHERE matter_id = ?1 AND evidence_case_id = ?2 AND node_kind = ?3 AND node_id = ?4",
            params![matter_id, case, node_kind, node],
            |row| row.get::<_, String>(0),
        )? {
            return Ok(existing);
        }
        let id = Uuid::now_v7().to_string();
        self.connection
            .prepare_cached(
                "INSERT INTO matter_citations
                   (id, matter_id, evidence_case_id, node_kind, node_id, author_user_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?
            .execute(params![
                id,
                matter_id,
                case,
                node_kind,
                node,
                author_user_id
            ])?;
        Ok(id)
    }

    /// Removes a citation. It is a pointer, not a record of anything.
    pub fn remove_citation(&self, citation_id: &str) -> Result<()> {
        let removed = self
            .connection
            .prepare_cached("DELETE FROM matter_citations WHERE id = ?1")?
            .execute(params![citation_id])?;
        if removed == 0 {
            return Err(Error::NotFound {
                kind: "citation",
                id: citation_id.to_owned(),
            });
        }
        Ok(())
    }

    fn citations(&self, matter_id: &str) -> Result<Vec<CitationRow>> {
        self.collect(
            "SELECT c.id, c.evidence_case_id, c.node_kind, c.node_id, u.display_name, c.created_at
             FROM matter_citations c JOIN users u ON u.id = c.author_user_id
             WHERE c.matter_id = ?1
             ORDER BY c.created_at, c.id",
            params![matter_id],
            |row| {
                Ok(CitationRow {
                    id: row.get(0)?,
                    evidence_case_id: row.get(1)?,
                    node_kind: row.get(2)?,
                    node_id: row.get(3)?,
                    cited_by: row.get(4)?,
                    cited_at: row.get(5)?,
                })
            },
        )
    }

    /// Ties two matters of the same client together.
    ///
    /// Enforces that both belong to one person — related matters are the office
    /// concept behind one setting spanning several cases, and a link across two
    /// clients would put somebody else's case on a docket row.
    pub fn link_matters(
        &self,
        matter_id: &str,
        related_matter_id: &str,
        relation: &str,
    ) -> Result<String> {
        let parsed = MatterLinkRelation::from_db(relation).ok_or_else(|| {
            Error::InvalidRecord(format!("unknown matter link relation `{relation}`"))
        })?;
        self.link_matters_typed(matter_id, related_matter_id, parsed)
    }

    /// Ties two matters of the same client together with a typed relation.
    pub fn link_matters_typed(
        &self,
        matter_id: &str,
        related_matter_id: &str,
        relation: MatterLinkRelation,
    ) -> Result<String> {
        self.link_matters_with_appellate_details(matter_id, related_matter_id, relation, None, None)
    }

    /// Ties two matters of the same client together with optional appellate
    /// docket metadata (`appellate_court_number`, `record_transmitted_on`).
    pub fn link_matters_with_appellate_details(
        &self,
        matter_id: &str,
        related_matter_id: &str,
        relation: MatterLinkRelation,
        appellate_court_number: Option<&str>,
        record_transmitted_on: Option<&str>,
    ) -> Result<String> {
        let owner = self.matter_client(matter_id)?;
        let other = self.matter_client(related_matter_id)?;
        if owner != other {
            return Err(Error::WrongClient {
                kind: "matter",
                id: related_matter_id.to_owned(),
            });
        }
        let transmitted = match optional_text(record_transmitted_on) {
            Some(date) => Some(CivilDate::require(&date)?.to_text()),
            None => None,
        };
        let appellate_num = optional_text(appellate_court_number);
        let id = Uuid::now_v7().to_string();
        self.connection
            .prepare_cached(
                "INSERT INTO matter_links
                   (id, matter_id, related_matter_id, relation, appellate_court_number, record_transmitted_on)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(matter_id, related_matter_id) DO UPDATE SET
                   relation = excluded.relation,
                   appellate_court_number = COALESCE(excluded.appellate_court_number, matter_links.appellate_court_number),
                   record_transmitted_on = COALESCE(excluded.record_transmitted_on, matter_links.record_transmitted_on)",
            )?
            .execute(params![
                id,
                matter_id,
                related_matter_id,
                relation.as_str(),
                appellate_num,
                transmitted,
            ])?;
        Ok(id)
    }

    /// Staffs somebody onto a matter.
    pub fn assign_to_matter(&self, proposal: &ProposedAssignment) -> Result<String> {
        self.matter_client(&proposal.matter_id)?;
        self.require_user(&proposal.user_id)?;
        self.require_user(&proposal.assigned_by_user_id)?;
        let id = Uuid::now_v7().to_string();
        self.connection
            .prepare_cached(
                "INSERT OR IGNORE INTO matter_assignments
                   (id, matter_id, user_id, role, assigned_by_user_id)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![
                id,
                proposal.matter_id,
                proposal.user_id,
                proposal.role.as_str(),
                proposal.assigned_by_user_id
            ])?;
        Ok(id)
    }

    /// One matter and everything hanging off it.
    pub fn matter_profile(&self, matter_id: &str) -> Result<MatterProfile> {
        let head = self
            .query_one(
                "SELECT m.client_id, c.display_name, m.caption, m.court_number, ct.name,
                        m.status, m.custody_state, m.offer_state, m.offer_summary,
                        m.charge_summary, m.opened_on, m.last_contact_on, m.evidence_case_id,
                        u.display_name, m.bond, m.facts_summary, m.disposition, m.disposed_on
                 FROM matters m
                 JOIN clients c ON c.id = m.client_id
                 JOIN users u ON u.id = m.author_user_id
                 LEFT JOIN courts ct ON ct.id = m.court_id
                 WHERE m.id = ?1",
                params![matter_id],
                |row| {
                    Ok(MatterProfile {
                        id: String::new(),
                        client_id: row.get(0)?,
                        client: row.get(1)?,
                        caption: row.get(2)?,
                        court_number: row.get(3)?,
                        court: row.get(4)?,
                        status: row.get(5)?,
                        custody_state: row.get(6)?,
                        offer_state: row.get(7)?,
                        offer_summary: row.get(8)?,
                        charge_summary: row.get(9)?,
                        opened_on: row.get(10)?,
                        last_contact_on: row.get(11)?,
                        evidence_case_id: row.get(12)?,
                        opened_by: row.get(13)?,
                        bond: row.get(14)?,
                        facts_summary: row.get(15)?,
                        disposition: row.get(16)?,
                        disposed_on: row.get(17)?,
                        custody_periods: Vec::new(),
                        credit_days: 0,
                        citations: Vec::new(),
                        assignments: Vec::new(),
                        related: Vec::new(),
                        settings: Vec::new(),
                        deadlines: Vec::new(),
                        notes: Vec::new(),
                        current_judgment: None,
                        credit_comparison: CustodyCreditComparison::default(),
                    })
                },
            )?
            .ok_or_else(|| Error::NotFound {
                kind: "matter",
                id: matter_id.to_owned(),
            })?;

        let assignments = self.collect(
            "SELECT u.display_name, a.role, b.display_name, a.assigned_at
             FROM matter_assignments a
             JOIN users u ON u.id = a.user_id
             JOIN users b ON b.id = a.assigned_by_user_id
             WHERE a.matter_id = ?1
             ORDER BY a.role, u.display_name",
            params![matter_id],
            |row| {
                Ok(MatterAssignmentRow {
                    user: row.get(0)?,
                    role: row.get(1)?,
                    assigned_by: row.get(2)?,
                    assigned_at: row.get(3)?,
                })
            },
        )?;
        let related = self.collect(
            "SELECT m.id, m.caption, m.court_number, l.relation,
                    l.appellate_court_number, l.record_transmitted_on
             FROM matter_links l JOIN matters m ON m.id = l.related_matter_id
             WHERE l.matter_id = ?1
             ORDER BY m.caption, m.id",
            params![matter_id],
            |row| {
                Ok(MatterLinkRow {
                    matter_id: row.get(0)?,
                    caption: row.get(1)?,
                    court_number: row.get(2)?,
                    relation: row.get(3)?,
                    appellate_court_number: row.get(4)?,
                    record_transmitted_on: row.get(5)?,
                })
            },
        )?;
        let settings = self.collect(
            "SELECT a.id, a.appearance_date, a.appearance_time, a.appearance_type, ct.name,
                    (SELECT count(*) FROM appearance_matters WHERE appearance_id = a.id),
                    a.outcome
             FROM appearances a
             JOIN appearance_matters am ON am.appearance_id = a.id
             LEFT JOIN courts ct ON ct.id = a.court_id
             WHERE am.matter_id = ?1 AND a.cancelled = 0
             ORDER BY a.appearance_date, COALESCE(a.appearance_time, '99:99'), a.id",
            params![matter_id],
            map_appearance_summary,
        )?;
        let today = self.today()?;
        let deadlines = self.deadline_rows("d.matter_id = ?1", params![matter_id], &today, None)?;
        let notes = self.notes_for(NoteScope::Matter, matter_id)?;
        let custody_periods = self.custody_periods(matter_id, &today)?;
        let credit_days: u32 = custody_periods.iter().map(|period| period.days).sum();
        let actual_days_recorded = (!custody_periods.is_empty()).then_some(credit_days);
        let current_judgment = self.current_judgment(matter_id)?;
        let judgment_credit_days = current_judgment
            .as_ref()
            .and_then(|judgment| judgment.credit_granted_days);
        let delta_days = match (actual_days_recorded, judgment_credit_days) {
            (Some(actual), Some(granted)) => Some(i64::from(granted) - i64::from(actual)),
            _ => None,
        };
        let credit_comparison = CustodyCreditComparison {
            actual_days_recorded,
            judgment_credit_days,
            delta_days,
        };

        Ok(MatterProfile {
            id: matter_id.to_owned(),
            credit_days,
            custody_periods,
            citations: self.citations(matter_id)?,
            assignments,
            related,
            settings,
            deadlines,
            notes,
            current_judgment,
            credit_comparison,
            ..head
        })
    }

    // ----- structured judgments & case resolution --------------------------

    /// Records a structured judgment, sentence terms, count dispositions, and
    /// appellate-rights consultation on a matter.
    ///
    /// If the matter already has a current judgment, the new row supersedes it
    /// with `version + 1` rather than modifying the prior record.
    pub fn record_judgment(&mut self, proposal: &ProposedJudgment) -> Result<JudgmentView> {
        let tx = self.connection.transaction()?;
        let judgment_id = Self::record_judgment_in_tx(&tx, proposal)?;
        tx.commit()?;
        self.judgment_by_id(&judgment_id)?
            .ok_or_else(|| Error::NotFound {
                kind: "judgment",
                id: judgment_id,
            })
    }

    fn record_judgment_in_tx(
        tx: &rusqlite::Transaction<'_>,
        proposal: &ProposedJudgment,
    ) -> Result<String> {
        let author_exists = tx
            .prepare_cached("SELECT 1 FROM users WHERE id = ?1")?
            .query_row(params![proposal.author_user_id], |_| Ok(()))
            .optional()?
            .is_some();
        if !author_exists {
            return Err(Error::NotFound {
                kind: "user",
                id: proposal.author_user_id.clone(),
            });
        }
        let matter_client: String = tx
            .prepare_cached("SELECT client_id FROM matters WHERE id = ?1")?
            .query_row(params![proposal.matter_id], |row| row.get(0))
            .optional()?
            .ok_or_else(|| Error::NotFound {
                kind: "matter",
                id: proposal.matter_id.clone(),
            })?;

        if let Some(other_id) = proposal.concurrent_with_matter_id.as_deref() {
            if other_id == proposal.matter_id {
                return Err(Error::InvalidRecord(
                    "a sentence cannot run concurrent or consecutive to the same matter".to_owned(),
                ));
            }
            let other_client: String = tx
                .prepare_cached("SELECT client_id FROM matters WHERE id = ?1")?
                .query_row(params![other_id], |row| row.get(0))
                .optional()?
                .ok_or_else(|| Error::NotFound {
                    kind: "matter",
                    id: other_id.to_owned(),
                })?;
            if other_client != matter_client {
                return Err(Error::WrongClient {
                    kind: "matter",
                    id: other_id.to_owned(),
                });
            }
        }

        let entered_on = CivilDate::require(&proposal.entered_on)?.to_text();
        let supervision_ends_on = optional_date(proposal.supervision_ends_on.as_deref())?;
        let diversion_review_on = optional_date(proposal.diversion_review_on.as_deref())?;
        let appeal_rights_advised_on = optional_date(proposal.appeal_rights_advised_on.as_deref())?;

        let previous: Option<(String, u32)> = tx
            .prepare_cached(
                "SELECT id, version FROM current_judgments WHERE matter_id = ?1 LIMIT 1",
            )?
            .query_row(params![proposal.matter_id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        let (supersedes_id, version) = match previous {
            Some((prev_id, prev_ver)) => (Some(prev_id), prev_ver + 1),
            None => (None, 1),
        };

        let id = supplied_or_generated(proposal.id.as_deref());
        let exists = tx
            .prepare_cached("SELECT 1 FROM judgments WHERE id = ?1")?
            .query_row(params![id], |_| Ok(()))
            .optional()?
            .is_some();
        if exists {
            return Err(Error::AlreadyExists {
                kind: "judgment",
                id,
            });
        }

        tx.prepare_cached(
            "INSERT INTO judgments (
                id, matter_id, entered_on, summary,
                incarceration_imposed, incarceration_suspended,
                sentence_concurrency, concurrent_with_matter_id,
                credit_granted_days, supervision_term, supervision_ends_on,
                fines_and_costs, restitution, diversion_review_on, collateral_terms,
                appeal_rights_advised_on, appeal_client_election, appeal_advice_notes,
                version, supersedes_judgment_id, author_user_id
             ) VALUES (
                ?1, ?2, ?3, ?4,
                ?5, ?6,
                ?7, ?8,
                ?9, ?10, ?11,
                ?12, ?13, ?14, ?15,
                ?16, ?17, ?18,
                ?19, ?20, ?21
             )",
        )?
        .execute(params![
            id,
            proposal.matter_id,
            entered_on,
            optional_text(proposal.summary.as_deref()),
            optional_text(proposal.incarceration_imposed.as_deref()),
            optional_text(proposal.incarceration_suspended.as_deref()),
            proposal.sentence_concurrency.as_str(),
            proposal.concurrent_with_matter_id,
            proposal.credit_granted_days.map(i64::from),
            optional_text(proposal.supervision_term.as_deref()),
            supervision_ends_on,
            optional_text(proposal.fines_and_costs.as_deref()),
            optional_text(proposal.restitution.as_deref()),
            diversion_review_on,
            optional_text(proposal.collateral_terms.as_deref()),
            appeal_rights_advised_on,
            proposal
                .appeal_client_election
                .map(crate::model::AppealClientElection::as_str),
            optional_text(proposal.appeal_advice_notes.as_deref()),
            i64::from(version),
            supersedes_id,
            proposal.author_user_id,
        ])?;

        for count in &proposal.counts {
            Self::insert_count_disposition_in_tx(tx, &id, count)?;
        }
        Ok(id)
    }

    fn insert_count_disposition_in_tx(
        tx: &rusqlite::Transaction<'_>,
        judgment_id: &str,
        count: &ProposedCountDisposition,
    ) -> Result<()> {
        if count.count_ordinal == 0 {
            return Err(Error::InvalidRecord(
                "count ordinal must start at 1".to_owned(),
            ));
        }
        let label = require_text(
            &count.count_label,
            "a count disposition must name the count",
        )?;
        let id = Uuid::now_v7().to_string();
        tx.prepare_cached(
            "INSERT INTO count_dispositions (
                id, judgment_id, count_ordinal, count_label,
                original_statute, original_grade, amended_statute, amended_grade,
                manner, sentence_terms, notes, evidence_charge_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )?
        .execute(params![
            id,
            judgment_id,
            i64::from(count.count_ordinal),
            label,
            optional_text(count.original_statute.as_deref()),
            optional_text(count.original_grade.as_deref()),
            optional_text(count.amended_statute.as_deref()),
            optional_text(count.amended_grade.as_deref()),
            count.manner.as_str(),
            optional_text(count.sentence_terms.as_deref()),
            optional_text(count.notes.as_deref()),
            optional_text(count.evidence_charge_id.as_deref()),
        ])?;
        Ok(())
    }

    /// Returns the current structured judgment for a matter, if one exists.
    pub fn current_judgment(&self, matter_id: &str) -> Result<Option<JudgmentView>> {
        let id: Option<String> = self.query_one(
            "SELECT id FROM current_judgments WHERE matter_id = ?1 LIMIT 1",
            params![matter_id],
            |row| row.get(0),
        )?;
        match id {
            Some(judgment_id) => self.judgment_by_id(&judgment_id),
            None => Ok(None),
        }
    }

    /// Returns every version of a matter's judgment, oldest first.
    pub fn judgment_history(&self, matter_id: &str) -> Result<Vec<JudgmentView>> {
        let ids: Vec<String> = self.collect(
            "SELECT id FROM judgments WHERE matter_id = ?1 ORDER BY version ASC, created_at ASC",
            params![matter_id],
            |row| row.get(0),
        )?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(view) = self.judgment_by_id(&id)? {
                out.push(view);
            }
        }
        Ok(out)
    }

    fn judgment_by_id(&self, judgment_id: &str) -> Result<Option<JudgmentView>> {
        let Some(head) = self.query_one(
            "SELECT j.id, j.matter_id, j.entered_on, j.summary,
                    j.incarceration_imposed, j.incarceration_suspended,
                    j.sentence_concurrency, j.concurrent_with_matter_id,
                    j.credit_granted_days, j.supervision_term, j.supervision_ends_on,
                    j.fines_and_costs, j.restitution, j.diversion_review_on, j.collateral_terms,
                    j.appeal_rights_advised_on, j.appeal_client_election, j.appeal_advice_notes,
                    j.version, j.supersedes_judgment_id, u.display_name, j.created_at
             FROM judgments j
             JOIN users u ON u.id = j.author_user_id
             WHERE j.id = ?1",
            params![judgment_id],
            |row| {
                let credit: Option<i64> = row.get(8)?;
                Ok(JudgmentView {
                    id: row.get(0)?,
                    matter_id: row.get(1)?,
                    entered_on: row.get(2)?,
                    summary: row.get(3)?,
                    incarceration_imposed: row.get(4)?,
                    incarceration_suspended: row.get(5)?,
                    sentence_concurrency: row.get(6)?,
                    concurrent_with_matter_id: row.get(7)?,
                    credit_granted_days: credit.map(|value| value as u32),
                    supervision_term: row.get(9)?,
                    supervision_ends_on: row.get(10)?,
                    fines_and_costs: row.get(11)?,
                    restitution: row.get(12)?,
                    diversion_review_on: row.get(13)?,
                    collateral_terms: row.get(14)?,
                    appeal_rights_advised_on: row.get(15)?,
                    appeal_client_election: row.get(16)?,
                    appeal_advice_notes: row.get(17)?,
                    version: row.get::<_, i64>(18)? as u32,
                    supersedes_judgment_id: row.get(19)?,
                    author: row.get(20)?,
                    created_at: row.get(21)?,
                    counts: Vec::new(),
                })
            },
        )?
        else {
            return Ok(None);
        };
        let counts = self.collect(
            "SELECT id, count_ordinal, count_label,
                    original_statute, original_grade, amended_statute, amended_grade,
                    manner, sentence_terms, notes, evidence_charge_id
             FROM count_dispositions
             WHERE judgment_id = ?1
             ORDER BY count_ordinal ASC",
            params![judgment_id],
            |row| {
                Ok(CountDispositionRow {
                    id: row.get(0)?,
                    count_ordinal: row.get::<_, i64>(1)? as u32,
                    count_label: row.get(2)?,
                    original_statute: row.get(3)?,
                    original_grade: row.get(4)?,
                    amended_statute: row.get(5)?,
                    amended_grade: row.get(6)?,
                    manner: row.get(7)?,
                    sentence_terms: row.get(8)?,
                    notes: row.get(9)?,
                    evidence_charge_id: row.get(10)?,
                })
            },
        )?;
        Ok(Some(JudgmentView { counts, ..head }))
    }

    /// Lists future uncancelled appearances attached to a matter strictly after `after_date`.
    pub fn future_appearances_for_matter(
        &self,
        matter_id: &str,
        after_date: &str,
    ) -> Result<Vec<AppearanceSummary>> {
        let after = CivilDate::require(after_date)?.to_text();
        self.collect(
            "SELECT a.id, a.appearance_date, a.appearance_time, a.appearance_type, ct.name,
                    (SELECT count(*) FROM appearance_matters WHERE appearance_id = a.id),
                    a.outcome
             FROM appearances a
             JOIN appearance_matters am ON am.appearance_id = a.id
             LEFT JOIN courts ct ON ct.id = a.court_id
             WHERE am.matter_id = ?1
               AND a.cancelled = 0
               AND a.appearance_date > ?2
             ORDER BY a.appearance_date, COALESCE(a.appearance_time, '99:99'), a.id",
            params![matter_id, after],
            map_appearance_summary,
        )
    }

    /// Sets or clears the per-matter override note on a court appearance.
    pub fn set_appearance_override_note(
        &self,
        appearance_id: &str,
        matter_id: &str,
        override_note: Option<&str>,
    ) -> Result<()> {
        let note = optional_text(override_note);
        let updated = self
            .connection
            .prepare_cached(
                "UPDATE appearance_matters SET override_note = ?3
                 WHERE appearance_id = ?1 AND matter_id = ?2",
            )?
            .execute(params![appearance_id, matter_id, note])?;
        if updated == 0 {
            return Err(Error::NotFound {
                kind: "matter on this setting",
                id: matter_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Resolves or disposes a matter atomically in one transaction.
    ///
    /// Updates `matters.{status, disposition, disposed_on}`, optionally appends
    /// a structured judgment + count dispositions, optionally closes any open
    /// custody period on `disposed_on`, optionally cancels/unlinks remaining
    /// future settings, and records any post-judgment statutory deadlines.
    pub fn resolve_matter(
        &mut self,
        matter_id: &str,
        draft: &MatterResolutionDraft,
    ) -> Result<ResolutionResult> {
        let disposed_on = CivilDate::require(&draft.disposed_on)?.to_text();
        let tx = self.connection.transaction()?;

        let author_exists = tx
            .prepare_cached("SELECT 1 FROM users WHERE id = ?1")?
            .query_row(params![draft.author_user_id], |_| Ok(()))
            .optional()?
            .is_some();
        if !author_exists {
            return Err(Error::NotFound {
                kind: "user",
                id: draft.author_user_id.clone(),
            });
        }
        let matter_exists = tx
            .prepare_cached("SELECT 1 FROM matters WHERE id = ?1")?
            .query_row(params![matter_id], |_| Ok(()))
            .optional()?
            .is_some();
        if !matter_exists {
            return Err(Error::NotFound {
                kind: "matter",
                id: matter_id.to_owned(),
            });
        }

        let summary = optional_text(draft.disposition_summary.as_deref()).or_else(|| {
            draft
                .judgment
                .as_ref()
                .and_then(|judgment| optional_text(judgment.summary.as_deref()))
        });

        tx.prepare_cached(
            "UPDATE matters
                SET status = ?2,
                    disposed_on = ?3,
                    disposition = COALESCE(?4, disposition)
              WHERE id = ?1",
        )?
        .execute(params![
            matter_id,
            draft.status.as_str(),
            disposed_on,
            summary
        ])?;

        let judgment_id = if let Some(judgment) = &draft.judgment {
            if judgment.matter_id != matter_id {
                return Err(Error::InvalidRecord(format!(
                    "judgment matter `{}` does not match `{matter_id}`",
                    judgment.matter_id
                )));
            }
            Some(Self::record_judgment_in_tx(&tx, judgment)?)
        } else {
            None
        };

        let mut closed_custody_period = false;
        if draft.close_open_custody {
            let open_period: Option<(String, String)> = tx
                .prepare_cached(
                    "SELECT id, began_on FROM custody_periods
                     WHERE matter_id = ?1 AND ended_on IS NULL LIMIT 1",
                )?
                .query_row(params![matter_id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?;
            if let Some((period_id, began_text)) = open_period {
                let began = CivilDate::require(&began_text)?;
                let ended = CivilDate::require(&disposed_on)?;
                if began.days_until(ended) < 0 {
                    return Err(Error::InvalidRecord(format!(
                        "cannot close custody period starting {began_text} on earlier disposition date {disposed_on}"
                    )));
                }
                tx.prepare_cached("UPDATE custody_periods SET ended_on = ?2 WHERE id = ?1")?
                    .execute(params![period_id, disposed_on])?;
                closed_custody_period = true;
            }
        }

        let mut cancelled_appearances = 0u32;
        let mut unlinked_appearances = 0u32;
        if draft.cancel_future_appearances {
            let future_rows: Vec<(String, i64)> = {
                let mut stmt = tx.prepare_cached(
                    "SELECT a.id,
                            (SELECT count(*) FROM appearance_matters WHERE appearance_id = a.id)
                     FROM appearances a
                     JOIN appearance_matters am ON am.appearance_id = a.id
                     WHERE am.matter_id = ?1
                       AND a.cancelled = 0
                       AND a.appearance_date > ?2
                     ORDER BY a.appearance_date, a.id",
                )?;
                let mapped = stmt.query_map(params![matter_id, disposed_on], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
                mapped.collect::<rusqlite::Result<Vec<_>>>()?
            };
            for (appearance_id, matter_count) in future_rows {
                if matter_count <= 1 {
                    tx.prepare_cached(
                        "UPDATE appearances SET cancelled = 1, cancelled_on = ?2
                         WHERE id = ?1 AND cancelled = 0",
                    )?
                    .execute(params![appearance_id, disposed_on])?;
                    cancelled_appearances += 1;
                } else {
                    tx.prepare_cached(
                        "DELETE FROM appearance_matters
                         WHERE appearance_id = ?1 AND matter_id = ?2",
                    )?
                    .execute(params![appearance_id, matter_id])?;
                    unlinked_appearances += 1;
                }
            }
        }

        let mut deadline_ids = Vec::with_capacity(draft.deadlines.len());
        for deadline in &draft.deadlines {
            if deadline.matter_id != matter_id {
                return Err(Error::InvalidRecord(format!(
                    "deadline matter `{}` does not match `{matter_id}`",
                    deadline.matter_id
                )));
            }
            let desc = require_text(&deadline.description, "a deadline must say what is owed")?;
            let due = CivilDate::require(&deadline.due_date)?.to_text();
            let id = supplied_or_generated(deadline.id.as_deref());
            tx.prepare_cached(
                "INSERT INTO deadlines
                   (id, matter_id, description, due_date, origin, author_user_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?
            .execute(params![
                id,
                matter_id,
                desc,
                due,
                deadline.origin.as_str(),
                deadline.author_user_id
            ])?;
            deadline_ids.push(id);
        }

        tx.commit()?;
        Ok(ResolutionResult {
            matter_id: matter_id.to_owned(),
            judgment_id,
            closed_custody_period,
            cancelled_appearances,
            unlinked_appearances,
            deadline_ids,
        })
    }

    /// Lists matters, open ones first, for a chooser.
    pub fn matters(&self) -> Result<Vec<MatterSummary>> {
        self.matter_summaries("1 = 1", params![])
    }

    fn matter_summaries<P: rusqlite::Params>(
        &self,
        predicate: &str,
        parameters: P,
    ) -> Result<Vec<MatterSummary>> {
        self.collect(
            &format!(
                "SELECT m.id, m.caption, m.court_number, ct.name, m.status, m.custody_state,
                        m.offer_state, m.charge_summary,
                        (SELECT min(a.appearance_date) FROM appearances a
                          JOIN appearance_matters am ON am.appearance_id = a.id
                          WHERE am.matter_id = m.id AND a.cancelled = 0),
                        (SELECT count(*) FROM deadlines d
                          WHERE d.matter_id = m.id AND d.satisfied = 0),
                        m.evidence_case_id, c.display_name
                 FROM matters m
                 JOIN clients c ON c.id = m.client_id
                 LEFT JOIN courts ct ON ct.id = m.court_id
                 WHERE {predicate}
                 ORDER BY CASE m.status WHEN 'open' THEN 1 WHEN 'pending_appointment' THEN 2
                                        ELSE 3 END,
                          m.caption, m.id"
            ),
            parameters,
            |row| {
                Ok(MatterSummary {
                    id: row.get(0)?,
                    caption: row.get(1)?,
                    court_number: row.get(2)?,
                    court: row.get(3)?,
                    status: row.get(4)?,
                    custody_state: row.get(5)?,
                    offer_state: row.get(6)?,
                    charge_summary: row.get(7)?,
                    next_setting: row.get(8)?,
                    open_deadlines: row.get(9)?,
                    evidence_case_id: row.get(10)?,
                    client: row.get(11)?,
                })
            },
        )
    }

    // ----- courts and settings ---------------------------------------------

    /// Records a court the office appears in.
    pub fn create_court(&self, proposal: &ProposedCourt) -> Result<String> {
        let name = require_text(&proposal.name, "a court must have a name")?;
        let id = supplied_or_generated(proposal.id.as_deref());
        self.refuse_existing("court", "courts", &id)?;
        self.connection
            .prepare_cached(
                "INSERT INTO courts (id, name, division, address, room)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![
                id,
                name,
                optional(proposal.division.as_deref()),
                optional(proposal.address.as_deref()),
                optional(proposal.room.as_deref())
            ])?;
        Ok(id)
    }

    /// Finds a judge by name at a court, or records one.
    ///
    /// The calendar's twin of [`Self::user_named`]: a docket names a judge,
    /// not an identifier, and the same judge scheduled twice is one row.
    pub fn judge_named(&self, court_id: Option<&str>, display_name: &str) -> Result<String> {
        let name = require_text(display_name, "a judge must have a name")?;
        if let Some(id) = self.query_one(
            "SELECT id FROM judges WHERE display_name = ?1 AND court_id IS ?2",
            params![name, optional(court_id)],
            |row| row.get::<_, String>(0),
        )? {
            return Ok(id);
        }
        self.create_judge(court_id, &name)
    }

    /// Lists judges with the court they sit in, for a chooser.
    pub fn judges(&self) -> Result<Vec<(String, String)>> {
        self.collect(
            "SELECT j.id,
                    j.display_name || COALESCE(' — ' || c.name, '')
             FROM judges j LEFT JOIN courts c ON c.id = j.court_id
             ORDER BY j.display_name, c.name, j.id",
            params![],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    }

    /// Records a judge as a reference row.
    pub fn create_judge(&self, court_id: Option<&str>, display_name: &str) -> Result<String> {
        let name = require_text(display_name, "a judge must have a name")?;
        let id = Uuid::now_v7().to_string();
        self.connection
            .prepare_cached("INSERT INTO judges (id, court_id, display_name) VALUES (?1, ?2, ?3)")?
            .execute(params![id, optional(court_id), name])?;
        Ok(id)
    }

    /// Lists courts by name.
    pub fn courts(&self) -> Result<Vec<(String, String)>> {
        self.collect(
            "SELECT id, name FROM courts ORDER BY name, division, id",
            params![],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    }

    /// Schedules one court setting spanning every named matter.
    ///
    /// Enforces the rule the whole calendar is built around: a setting belongs
    /// to a client and covers that client's matters, so a person called on
    /// three cases at nine o'clock has one place to be and the docket has one
    /// row for it. At least one matter is required, and a matter belonging to
    /// anybody else is refused.
    pub fn schedule_appearance(&mut self, proposal: &ProposedAppearance) -> Result<String> {
        self.require_user(&proposal.author_user_id)?;
        self.require_client(&proposal.client_id)?;
        if proposal.matter_ids.is_empty() {
            return Err(Error::InvalidRecord(
                "a setting must cover at least one matter".to_owned(),
            ));
        }
        for matter_id in &proposal.matter_ids {
            if self.matter_client(matter_id)? != proposal.client_id {
                return Err(Error::WrongClient {
                    kind: "matter",
                    id: matter_id.clone(),
                });
            }
        }
        let date = CivilDate::require(&proposal.appearance_date)?.to_text();
        let time = match proposal.appearance_time.as_deref() {
            Some(text) if !text.trim().is_empty() => Some(require_time(text.trim())?),
            _ => None,
        };
        let id = supplied_or_generated(proposal.id.as_deref());
        self.refuse_existing("appearance", "appearances", &id)?;

        let transaction = self.connection.transaction()?;
        transaction.execute(
            "INSERT INTO appearances
               (id, client_id, court_id, judge_id, appearance_date, appearance_time,
                appearance_type, notes, author_user_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                proposal.client_id,
                optional(proposal.court_id.as_deref()),
                optional(proposal.judge_id.as_deref()),
                date,
                time,
                proposal.appearance_type.as_str(),
                optional(proposal.notes.as_deref()),
                proposal.author_user_id
            ],
        )?;
        for matter_id in &proposal.matter_ids {
            transaction.execute(
                "INSERT INTO appearance_matters (id, appearance_id, matter_id)
                 VALUES (?1, ?2, ?3)",
                params![Uuid::now_v7().to_string(), id, matter_id],
            )?;
        }
        transaction.commit()?;
        Ok(id)
    }

    /// Adds one more of the client's matters to an existing setting, or records
    /// how a matter already on it is being handled differently.
    ///
    /// An override is how one case is continued or passed inside a setting the
    /// rest share, without splitting the setting into two rows.
    pub fn link_matter_to_appearance(
        &self,
        appearance_id: &str,
        matter_id: &str,
        override_note: Option<&str>,
    ) -> Result<()> {
        let owner = self
            .query_one(
                "SELECT client_id FROM appearances WHERE id = ?1",
                params![appearance_id],
                |row| row.get::<_, String>(0),
            )?
            .ok_or_else(|| Error::NotFound {
                kind: "appearance",
                id: appearance_id.to_owned(),
            })?;
        if self.matter_client(matter_id)? != owner {
            return Err(Error::WrongClient {
                kind: "matter",
                id: matter_id.to_owned(),
            });
        }
        self.connection
            .prepare_cached(
                "INSERT INTO appearance_matters (id, appearance_id, matter_id, override_note)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(appearance_id, matter_id)
                 DO UPDATE SET override_note = excluded.override_note",
            )?
            .execute(params![
                Uuid::now_v7().to_string(),
                appearance_id,
                matter_id,
                optional(override_note)
            ])?;
        Ok(())
    }

    /// Removes one matter from a setting, leaving the setting and the rest of
    /// its matters alone.
    ///
    /// Emptying a setting of every matter is refused by the schema: cancelling
    /// a setting is a deletion of the setting, not an emptying of it.
    pub fn unlink_matter_from_appearance(
        &self,
        appearance_id: &str,
        matter_id: &str,
    ) -> Result<()> {
        let removed = self
            .connection
            .prepare_cached(
                "DELETE FROM appearance_matters WHERE appearance_id = ?1 AND matter_id = ?2",
            )?
            .execute(params![appearance_id, matter_id])?;
        if removed == 0 {
            return Err(Error::NotFound {
                kind: "matter on this setting",
                id: matter_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Strikes a setting from the calendar.
    ///
    /// A cancellation is recorded, not erased. Notes may already hang off the
    /// setting and notes are append-only, so deleting the row would either fail
    /// on the foreign key or take somebody's written words with it. Every
    /// docket read filters cancelled settings out; the record stays.
    pub fn cancel_appearance(&self, appearance_id: &str, on: &str) -> Result<()> {
        let on = CivilDate::require(on)?.to_text();
        let updated = self
            .connection
            .prepare_cached(
                "UPDATE appearances SET cancelled = 1, cancelled_on = ?2
                 WHERE id = ?1 AND cancelled = 0",
            )?
            .execute(params![appearance_id, on])?;
        if updated == 0 {
            return Err(Error::NotFound {
                kind: "open appearance",
                id: appearance_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Records what happened at a setting.
    pub fn record_appearance_outcome(&self, appearance_id: &str, outcome: &str) -> Result<()> {
        let outcome = require_text(outcome, "an outcome must say something")?;
        let updated = self
            .connection
            .prepare_cached("UPDATE appearances SET outcome = ?2 WHERE id = ?1")?
            .execute(params![appearance_id, outcome])?;
        if updated == 0 {
            return Err(Error::NotFound {
                kind: "appearance",
                id: appearance_id.to_owned(),
            });
        }
        Ok(())
    }

    // ----- deadlines -------------------------------------------------------

    /// Records something owed by a date.
    pub fn record_deadline(&self, proposal: &ProposedDeadline) -> Result<String> {
        self.require_user(&proposal.author_user_id)?;
        self.matter_client(&proposal.matter_id)?;
        let description = require_text(&proposal.description, "a deadline must say what is owed")?;
        let due = CivilDate::require(&proposal.due_date)?.to_text();
        let id = supplied_or_generated(proposal.id.as_deref());
        self.refuse_existing("deadline", "deadlines", &id)?;
        self.connection
            .prepare_cached(
                "INSERT INTO deadlines
                   (id, matter_id, description, due_date, origin, author_user_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?
            .execute(params![
                id,
                proposal.matter_id,
                description,
                due,
                proposal.origin.as_str(),
                proposal.author_user_id
            ])?;
        Ok(id)
    }

    /// Records a deadline as met on a date.
    pub fn satisfy_deadline(&self, deadline_id: &str, as_of: &str) -> Result<()> {
        let on = CivilDate::require(as_of)?.to_text();
        let updated = self
            .connection
            .prepare_cached("UPDATE deadlines SET satisfied = 1, satisfied_on = ?2 WHERE id = ?1")?
            .execute(params![deadline_id, on])?;
        if updated == 0 {
            return Err(Error::NotFound {
                kind: "deadline",
                id: deadline_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Deadlines still owed, split into what is already past and what is coming.
    pub fn upcoming_deadlines(&self, as_of: &str, within_days: u32) -> Result<UpcomingDeadlines> {
        let start = CivilDate::require(as_of)?;
        let horizon = start.add_days(i64::from(within_days)).to_text();
        let as_of = start.to_text();
        let overdue = self.deadline_rows(
            "d.satisfied = 0 AND d.due_date < ?1",
            params![as_of],
            &as_of,
            Some("d.due_date ASC"),
        )?;
        let upcoming = self.deadline_rows(
            "d.satisfied = 0 AND d.due_date >= ?1 AND d.due_date <= ?2",
            params![as_of, horizon],
            &as_of,
            Some("d.due_date ASC"),
        )?;
        Ok(UpcomingDeadlines {
            as_of,
            within_days,
            overdue,
            upcoming,
        })
    }

    fn deadline_rows<P: rusqlite::Params>(
        &self,
        predicate: &str,
        parameters: P,
        as_of: &str,
        order: Option<&str>,
    ) -> Result<Vec<DeadlineRow>> {
        let measuring = CivilDate::require(as_of)?;
        let order = order.unwrap_or("d.due_date ASC");
        self.collect(
            &format!(
                "SELECT d.id, d.matter_id, m.caption, m.court_number, c.display_name,
                        d.description, d.due_date, d.origin, d.satisfied
                 FROM deadlines d
                 JOIN matters m ON m.id = d.matter_id
                 JOIN clients c ON c.id = m.client_id
                 WHERE {predicate}
                 ORDER BY {order}, m.caption, d.id"
            ),
            parameters,
            |row| {
                let due: String = row.get(6)?;
                Ok(DeadlineRow {
                    id: row.get(0)?,
                    matter_id: row.get(1)?,
                    matter: row.get(2)?,
                    court_number: row.get(3)?,
                    client: row.get(4)?,
                    description: row.get(5)?,
                    days_remaining: CivilDate::parse(&due)
                        .map_or(0, |date| measuring.days_until(date)),
                    due_date: due,
                    origin: row.get(7)?,
                    satisfied: row.get::<_, i64>(8)? == 1,
                })
            },
        )
    }

    // ----- the docket ------------------------------------------------------

    /// Every setting on one day, one row per setting.
    pub fn docket_day(&self, date: &str) -> Result<DocketDay> {
        let day = CivilDate::require(date)?;
        let date = day.to_text();
        let settings = self.docket_entries("a.appearance_date = ?1", params![date])?;
        let deadlines_due = self.deadline_rows(
            "d.satisfied = 0 AND d.due_date = ?1",
            params![date],
            &date,
            None,
        )?;
        Ok(DocketDay {
            weekday: day.weekday().as_str().to_owned(),
            date,
            settings,
            deadlines_due,
        })
    }

    /// Every day in a range, in order, including days with nothing on them.
    ///
    /// An empty day is still a day a defender has to know is empty, so it is
    /// returned rather than skipped.
    pub fn docket_range(&self, start_date: &str, end_date: &str) -> Result<Vec<DocketDay>> {
        let start = CivilDate::require(start_date)?;
        let end = CivilDate::require(end_date)?;
        if start.days_until(end) < 0 {
            return Err(Error::InvalidRecord(
                "a docket range ends on or after it starts".to_owned(),
            ));
        }
        let mut days = Vec::new();
        let mut cursor = start;
        while cursor <= end {
            days.push(self.docket_day(&cursor.to_text())?);
            cursor = cursor.add_days(1);
        }
        Ok(days)
    }

    /// The week containing a date, Monday through Sunday.
    pub fn docket_week(&self, containing: &str) -> Result<Vec<DocketDay>> {
        let day = CivilDate::require(containing)?;
        self.docket_range(&day.week_start().to_text(), &day.week_end().to_text())
    }

    fn docket_entries<P: rusqlite::Params>(
        &self,
        predicate: &str,
        parameters: P,
    ) -> Result<Vec<DocketEntry>> {
        let mut entries = self.collect(
            &format!(
                "SELECT a.id, a.appearance_date, a.appearance_time, a.appearance_type,
                        ct.name, ct.room, j.display_name, a.client_id, c.display_name, a.outcome
                 FROM appearances a
                 JOIN clients c ON c.id = a.client_id
                 LEFT JOIN courts ct ON ct.id = a.court_id
                 LEFT JOIN judges j ON j.id = a.judge_id
                 WHERE a.cancelled = 0 AND ({predicate})
                 ORDER BY a.appearance_date, COALESCE(a.appearance_time, '99:99'),
                          c.display_name, a.id"
            ),
            parameters,
            |row| {
                Ok(DocketEntry {
                    id: row.get(0)?,
                    date: row.get(1)?,
                    time: row.get(2)?,
                    appearance_type: row.get(3)?,
                    court: row.get(4)?,
                    room: row.get(5)?,
                    judge: row.get(6)?,
                    client_id: row.get(7)?,
                    client: row.get(8)?,
                    matters: Vec::new(),
                    last_contact: None,
                    open_deadlines: 0,
                    notes: 0,
                    outcome: row.get(9)?,
                    alerts: Vec::new(),
                })
            },
        )?;

        let today = self.today()?;
        let mut lines = self.connection.prepare_cached(
            "SELECT m.id, m.caption, m.court_number, m.charge_summary, m.status,
                    m.custody_state, m.offer_state, m.offer_summary, am.override_note,
                    m.evidence_case_id, m.last_contact_on,
                    (SELECT count(*) FROM deadlines d
                      WHERE d.matter_id = m.id AND d.satisfied = 0),
                    m.bond
             FROM appearance_matters am
             JOIN matters m ON m.id = am.matter_id
             WHERE am.appearance_id = ?1
             ORDER BY COALESCE(m.court_number, ''), m.caption, m.id",
        )?;
        let mut note_count = self.connection.prepare_cached(
            "SELECT count(*) FROM notes n
             WHERE n.appearance_id = ?1
               AND NOT EXISTS (SELECT 1 FROM notes later WHERE later.supersedes_note_id = n.id)",
        )?;

        for entry in &mut entries {
            let mut last_contact: Option<String> = None;
            let mut open_deadlines = 0_u32;
            entry.matters = lines
                .query_map(params![entry.id], |row| {
                    let contact: Option<String> = row.get(10)?;
                    if let Some(seen) = contact
                        && last_contact
                            .as_deref()
                            .is_none_or(|held| held < seen.as_str())
                    {
                        last_contact = Some(seen);
                    }
                    open_deadlines += row.get::<_, u32>(11)?;
                    Ok(DocketMatterLine {
                        id: row.get(0)?,
                        caption: row.get(1)?,
                        court_number: row.get(2)?,
                        charge_summary: row.get(3)?,
                        status: row.get(4)?,
                        custody_state: row.get(5)?,
                        offer_state: row.get(6)?,
                        offer_summary: row.get(7)?,
                        override_note: row.get(8)?,
                        evidence_case_id: row.get(9)?,
                        bond: row.get(12)?,
                        credit_days: 0,
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for line in &mut entry.matters {
                line.credit_days = self
                    .custody_periods(&line.id, &today)?
                    .iter()
                    .map(|period| period.days)
                    .sum();
            }
            entry.alerts = self
                .alerts(&entry.client_id)?
                .into_iter()
                .map(|alert| alert.text)
                .collect();
            entry.last_contact = last_contact;
            entry.open_deadlines = open_deadlines;
            entry.notes = note_count.query_row(params![entry.id], |row| row.get(0))?;
        }
        Ok(entries)
    }

    /// The client's next setting on or after today, across every matter.
    fn next_setting_for_client(&self, client_id: &str) -> Result<Option<AppearanceSummary>> {
        let today = self.today()?;
        self.query_one(
            "SELECT a.id, a.appearance_date, a.appearance_time, a.appearance_type, ct.name,
                    (SELECT count(*) FROM appearance_matters WHERE appearance_id = a.id),
                    a.outcome
             FROM appearances a
             LEFT JOIN courts ct ON ct.id = a.court_id
             WHERE a.cancelled = 0 AND a.client_id = ?1 AND a.appearance_date >= ?2
             ORDER BY a.appearance_date, COALESCE(a.appearance_time, '99:99'), a.id
             LIMIT 1",
            params![client_id, today],
            map_appearance_summary,
        )
    }

    // ----- notes -----------------------------------------------------------

    /// Writes a note on a client, a matter, or a setting.
    ///
    /// Enforces a real author, exactly one scope, and a body that says
    /// something. Mentions are read out of the text once, here, so a later read
    /// never rescans it.
    pub fn write_note(&mut self, proposal: &ProposedNote) -> Result<NoteEntry> {
        self.require_user(&proposal.author_user_id)?;
        let (scope, subject) = self.note_scope(proposal)?;
        let body = require_text(&proposal.body, "a note must say something")?;
        let occurred_on = optional_date(proposal.occurred_on.as_deref())?;
        if proposal.kind == Some(NoteKind::Coverage) && scope != NoteScope::Client {
            return Err(Error::InvalidRecord(
                "a coverage note is filed under the client".to_owned(),
            ));
        }
        let id = supplied_or_generated(proposal.id.as_deref());
        self.refuse_existing("note", "notes", &id)?;
        self.insert_note(&NoteVersion {
            id: &id,
            scope,
            subject_id: &subject,
            body: &body,
            version: 1,
            supersedes: None,
            author_user_id: &proposal.author_user_id,
            kind: proposal.kind,
            occurred_on: occurred_on.as_deref(),
        })?;
        self.note(&id)
    }

    /// Writes the next version of a note.
    ///
    /// The predecessor is not altered — the schema makes that impossible — so an
    /// edit is a new row that supersedes the old one, visible in the history and
    /// filtered out of every view. Revising an already-superseded version is
    /// refused, because two revisions of one note would fork its history.
    pub fn revise_note(&mut self, note_id: &str, proposal: &ProposedNote) -> Result<NoteEntry> {
        self.require_user(&proposal.author_user_id)?;
        let current = self.note(note_id)?;
        if let Some(successor) = self.query_one(
            "SELECT id FROM notes WHERE supersedes_note_id = ?1",
            params![note_id],
            |row| row.get::<_, String>(0),
        )? {
            return Err(Error::Superseded {
                id: note_id.to_owned(),
                by: Some(successor),
            });
        }
        let scope = NoteScope::from_db(&current.scope).ok_or_else(|| {
            Error::InvalidRecord(format!("note `{note_id}` has an unreadable scope"))
        })?;
        let body = require_text(&proposal.body, "a note must say something")?;
        // A revision corrects the words. The kind and the day it happened come
        // along unless the revision says otherwise.
        let kind = proposal
            .kind
            .or_else(|| current.kind.as_deref().and_then(NoteKind::from_db));
        let occurred_on =
            optional_date(proposal.occurred_on.as_deref())?.or_else(|| current.occurred_on.clone());
        if kind == Some(NoteKind::Coverage) && scope != NoteScope::Client {
            return Err(Error::InvalidRecord(
                "a coverage note is filed under the client".to_owned(),
            ));
        }
        let id = supplied_or_generated(proposal.id.as_deref());
        self.refuse_existing("note", "notes", &id)?;
        self.insert_note(&NoteVersion {
            id: &id,
            scope,
            subject_id: &current.subject_id,
            body: &body,
            version: current.version + 1,
            supersedes: Some(note_id),
            author_user_id: &proposal.author_user_id,
            kind,
            occurred_on: occurred_on.as_deref(),
        })?;
        self.note(&id)
    }

    fn insert_note(&mut self, version: &NoteVersion<'_>) -> Result<()> {
        let today = self.today()?;
        let transaction = self.connection.transaction()?;
        let (client, matter, appearance) = match version.scope {
            NoteScope::Client => (Some(version.subject_id), None, None),
            NoteScope::Matter => (None, Some(version.subject_id), None),
            NoteScope::Appearance => (None, None, Some(version.subject_id)),
        };
        transaction.execute(
            "INSERT INTO notes
               (id, client_id, matter_id, appearance_id, body, version, supersedes_note_id,
                author_user_id, kind, occurred_on)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                version.id,
                client,
                matter,
                appearance,
                version.body,
                version.version,
                version.supersedes,
                version.author_user_id,
                version.kind.map(NoteKind::as_str),
                version.occurred_on
            ],
        )?;
        if version.kind == Some(NoteKind::Client) {
            // Talking to the client is contact, so the log line is the only
            // thing a defender has to write. It raises the date and never
            // lowers it: an old meeting logged late does not undo a newer one.
            transaction.execute(
                "UPDATE matters SET last_contact_on = ?4
                 WHERE (last_contact_on IS NULL OR last_contact_on < ?4)
                   AND (id = ?2
                        OR (?1 IS NOT NULL AND client_id = ?1 AND status <> 'closed')
                        OR id IN (SELECT matter_id FROM appearance_matters
                                   WHERE appearance_id = ?3))",
                params![
                    client,
                    matter,
                    appearance,
                    version.occurred_on.unwrap_or(&today)
                ],
            )?;
        }
        for tag in mentions_in(version.body) {
            transaction.execute(
                "INSERT OR IGNORE INTO note_mentions (id, note_id, tag) VALUES (?1, ?2, ?3)",
                params![Uuid::now_v7().to_string(), version.id, tag.as_str()],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    fn note_scope(&self, proposal: &ProposedNote) -> Result<(NoteScope, String)> {
        let named: Vec<(NoteScope, &str)> = [
            (NoteScope::Client, proposal.client_id.as_deref()),
            (NoteScope::Matter, proposal.matter_id.as_deref()),
            (NoteScope::Appearance, proposal.appearance_id.as_deref()),
        ]
        .into_iter()
        .filter_map(|(scope, id)| {
            id.map(str::trim)
                .filter(|id| !id.is_empty())
                .map(|id| (scope, id))
        })
        .collect();

        let [(scope, subject)] = named.as_slice() else {
            return Err(Error::InvalidRecord(
                "a note belongs to exactly one of a client, a matter, or a setting".to_owned(),
            ));
        };
        match scope {
            NoteScope::Client => {
                self.require_client(subject)?;
            }
            NoteScope::Matter => {
                self.matter_client(subject)?;
            }
            NoteScope::Appearance => {
                if !self.exists("SELECT 1 FROM appearances WHERE id = ?1", params![subject])? {
                    return Err(Error::NotFound {
                        kind: "appearance",
                        id: (*subject).to_owned(),
                    });
                }
            }
        }
        Ok((*scope, (*subject).to_owned()))
    }

    /// One note by identifier, whether or not it is still current.
    pub fn note(&self, note_id: &str) -> Result<NoteEntry> {
        let mut entry = self
            .query_one(
                "SELECT n.id, n.client_id, n.matter_id, n.appearance_id, n.body, n.version,
                        n.supersedes_note_id, u.display_name, n.created_at, n.kind,
                        n.occurred_on
                 FROM notes n JOIN users u ON u.id = n.author_user_id
                 WHERE n.id = ?1",
                params![note_id],
                map_note,
            )?
            .ok_or_else(|| Error::NotFound {
                kind: "note",
                id: note_id.to_owned(),
            })?;
        entry.mentions = self.mentions_of(note_id)?;
        Ok(entry)
    }

    /// Current notes on one subject, newest first.
    pub fn notes_for(&self, scope: NoteScope, subject_id: &str) -> Result<Vec<NoteEntry>> {
        let column = match scope {
            NoteScope::Client => "client_id",
            NoteScope::Matter => "matter_id",
            NoteScope::Appearance => "appearance_id",
        };
        let mut entries = self.collect(
            &format!(
                "SELECT n.id, n.client_id, n.matter_id, n.appearance_id, n.body, n.version,
                        n.supersedes_note_id, u.display_name, n.created_at, n.kind,
                        n.occurred_on
                 FROM notes n JOIN users u ON u.id = n.author_user_id
                 WHERE n.{column} = ?1
                   AND NOT EXISTS (SELECT 1 FROM notes later
                                    WHERE later.supersedes_note_id = n.id)
                 ORDER BY n.created_at DESC, n.id DESC"
            ),
            params![subject_id],
            map_note,
        )?;
        for entry in &mut entries {
            entry.mentions = self.mentions_of(&entry.id)?;
        }
        Ok(entries)
    }

    /// Every version of one note, oldest first.
    ///
    /// This is what makes an edit visible rather than silent: the superseded
    /// text is still here, with the name of whoever wrote it.
    pub fn note_history(&self, note_id: &str) -> Result<NoteHistory> {
        let mut chain = vec![self.note(note_id)?];
        while let Some(previous) = chain
            .last()
            .and_then(|entry| entry.supersedes_note_id.clone())
        {
            chain.push(self.note(&previous)?);
        }
        chain.reverse();

        let mut current = self.note(note_id)?;
        while let Some(next) = self.query_one(
            "SELECT id FROM notes WHERE supersedes_note_id = ?1",
            params![current.id],
            |row| row.get::<_, String>(0),
        )? {
            current = self.note(&next)?;
            chain.push(current.clone());
        }
        Ok(NoteHistory {
            current_id: current.id,
            versions: chain,
        })
    }

    fn mentions_of(&self, note_id: &str) -> Result<Vec<String>> {
        self.collect(
            "SELECT tag FROM note_mentions WHERE note_id = ?1 ORDER BY tag",
            params![note_id],
            |row| row.get(0),
        )
    }

    /// Current notes carrying one mention, across the whole office.
    pub fn notes_mentioning(&self, tag: MentionTag) -> Result<Vec<NoteEntry>> {
        let mut entries = self.collect(
            "SELECT n.id, n.client_id, n.matter_id, n.appearance_id, n.body, n.version,
                    n.supersedes_note_id, u.display_name, n.created_at, n.kind, n.occurred_on
             FROM notes n
             JOIN users u ON u.id = n.author_user_id
             JOIN note_mentions t ON t.note_id = n.id
             WHERE t.tag = ?1
               AND NOT EXISTS (SELECT 1 FROM notes later WHERE later.supersedes_note_id = n.id)
             ORDER BY n.created_at DESC, n.id DESC",
            params![tag.as_str()],
            map_note,
        )?;
        for entry in &mut entries {
            entry.mentions = self.mentions_of(&entry.id)?;
        }
        Ok(entries)
    }

    // ----- the case log ----------------------------------------------------

    /// One client's case log: every dated line across every matter they have.
    ///
    /// Newest first. A line is a current note filed under the client, one of
    /// their matters, or one of their settings — or a setting with a recorded
    /// outcome, which is derived here so that what happened in court is written
    /// once, on the setting. A line is dated the day the thing happened when
    /// somebody recorded that, the setting's day when it is filed under one,
    /// and otherwise the local day it was written. Coverage notes are not log
    /// lines; [`Self::coverage_note`] reads the current one.
    pub fn client_log(&self, client_id: &str) -> Result<Vec<LogEntry>> {
        self.require_client(client_id)?;
        let mut entries = self.collect(
            "SELECT n.id, n.client_id, n.matter_id, n.appearance_id, n.body, n.version,
                    n.supersedes_note_id, u.display_name, n.created_at, n.kind, n.occurred_on,
                    COALESCE(n.occurred_on, a.appearance_date, date(n.created_at, 'localtime')),
                    a.appearance_type
             FROM notes n
             JOIN users u ON u.id = n.author_user_id
             LEFT JOIN appearances a ON a.id = n.appearance_id
             WHERE (n.client_id = ?1
                    OR n.matter_id IN (SELECT id FROM matters WHERE client_id = ?1)
                    OR n.appearance_id IN (SELECT id FROM appearances WHERE client_id = ?1))
               AND COALESCE(n.kind, 'memo') <> 'coverage'
               AND NOT EXISTS (SELECT 1 FROM notes later WHERE later.supersedes_note_id = n.id)",
            params![client_id],
            |row| {
                let note = map_note(row)?;
                let setting_type: Option<String> = row.get(12)?;
                let kind = note.kind.as_deref().and_then(NoteKind::from_db);
                // A note on a setting with no kind of its own is a court note.
                let kind = kind.unwrap_or(if setting_type.is_some() {
                    NoteKind::Court
                } else {
                    NoteKind::Memo
                });
                let label = match (&setting_type, kind) {
                    (Some(setting), NoteKind::Court) => setting.to_uppercase(),
                    _ => kind.code().to_owned(),
                };
                Ok(LogEntry {
                    date: row.get(11)?,
                    kind: kind.as_str().to_owned(),
                    label,
                    body: note.body.clone(),
                    matters: Vec::new(),
                    setting_id: (note.scope == "appearance").then(|| note.subject_id.clone()),
                    note: Some(note),
                })
            },
        )?;
        for entry in &mut entries {
            let Some(note) = entry.note.as_mut() else {
                continue;
            };
            note.mentions = self.mentions_of(&note.id)?;
            entry.matters = match note.scope.as_str() {
                "matter" => self.matter_numbers("m.id = ?1", &note.subject_id)?,
                "appearance" => self.matter_numbers(
                    "m.id IN (SELECT matter_id FROM appearance_matters WHERE appearance_id = ?1)",
                    &note.subject_id,
                )?,
                _ => Vec::new(),
            };
        }

        let outcomes: Vec<(String, String, String, String)> = self.collect(
            "SELECT a.id, a.appearance_date, a.appearance_type, a.outcome
             FROM appearances a
             WHERE a.client_id = ?1 AND a.cancelled = 0
               AND a.outcome IS NOT NULL AND length(trim(a.outcome)) > 0",
            params![client_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        for (setting_id, date, setting_type, outcome) in outcomes {
            entries.push(LogEntry {
                date,
                kind: NoteKind::Court.as_str().to_owned(),
                label: setting_type.to_uppercase(),
                body: outcome,
                matters: self.matter_numbers(
                    "m.id IN (SELECT matter_id FROM appearance_matters WHERE appearance_id = ?1)",
                    &setting_id,
                )?,
                setting_id: Some(setting_id),
                note: None,
            });
        }

        // Newest day first; within a day the setting's own outcome leads, then
        // notes in the order they were written.
        entries.sort_by(|left, right| {
            let written = |entry: &LogEntry| {
                entry
                    .note
                    .as_ref()
                    .map(|note| (note.created_at.clone(), note.id.clone()))
            };
            right
                .date
                .cmp(&left.date)
                .then_with(|| written(left).cmp(&written(right)))
        });
        Ok(entries)
    }

    /// Court numbers — or captions, where a matter has none — of some matters.
    fn matter_numbers(&self, predicate: &str, subject_id: &str) -> Result<Vec<String>> {
        self.collect(
            &format!(
                "SELECT COALESCE(m.court_number, m.caption) FROM matters m
                 WHERE {predicate}
                 ORDER BY COALESCE(m.court_number, ''), m.caption, m.id"
            ),
            params![subject_id],
            |row| row.get(0),
        )
    }

    /// The standing instruction for whoever covers this client's hearing.
    pub fn coverage_note(&self, client_id: &str) -> Result<Option<NoteEntry>> {
        self.query_one(
            "SELECT n.id, n.client_id, n.matter_id, n.appearance_id, n.body, n.version,
                    n.supersedes_note_id, u.display_name, n.created_at, n.kind, n.occurred_on
             FROM notes n JOIN users u ON u.id = n.author_user_id
             WHERE n.client_id = ?1 AND n.kind = 'coverage'
               AND NOT EXISTS (SELECT 1 FROM notes later WHERE later.supersedes_note_id = n.id)
             ORDER BY n.created_at DESC, n.id DESC
             LIMIT 1",
            params![client_id],
            map_note,
        )
    }

    /// Writes the coverage note, superseding the one already there.
    ///
    /// There is one current coverage note per client. It is revised the way
    /// every note is — by a new version — so what a stand-in was told last
    /// month is still in the history.
    pub fn set_coverage_note(
        &mut self,
        client_id: &str,
        body: &str,
        author_user_id: &str,
    ) -> Result<NoteEntry> {
        let proposal = ProposedNote {
            id: None,
            client_id: Some(client_id.to_owned()),
            matter_id: None,
            appearance_id: None,
            body: body.to_owned(),
            kind: Some(NoteKind::Coverage),
            occurred_on: None,
            author_user_id: author_user_id.to_owned(),
        };
        match self.coverage_note(client_id)? {
            Some(current) => self.revise_note(&current.id, &proposal),
            None => self.write_note(&proposal),
        }
    }

    // ----- search and conflicts --------------------------------------------

    /// Finds office records by their words, best match first.
    ///
    /// Spans clients, matters, notes, users and courts, and reaches nothing
    /// else.
    ///
    /// The query is plain text, not a query language. Somebody looking for
    /// `CR-2026-491` or `(555) 481-2290` is typing a case number and a phone
    /// number, not writing an expression, and full-text syntax would read the
    /// hyphens and parentheses as operators and return nothing. Every term is
    /// quoted into a literal by [`fts_query`]; only bare uppercase `AND`, `OR`
    /// and `NOT` keep their meaning. Evidence search is the one with a syntax,
    /// and it stays that way.
    ///
    /// A query that reduces to a run of digits is also matched against the
    /// digits-only form of every phone number, because the tokenizer splits on
    /// punctuation and an unpunctuated query would otherwise miss a punctuated
    /// record.
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<OfficeSearchHit>> {
        let query = query.trim();
        if query.is_empty() {
            return Err(Error::InvalidSearch("a search needs a term".to_owned()));
        }
        let mut expression = fts_query(query);
        let digits = digits_of(query);
        if digits.len() >= 7 && digits != query {
            expression = format!("({expression}) OR \"{digits}\"");
        }

        self.collect(
            "SELECT d.kind, d.subject_id, d.title,
                    snippet(office_search, 1, '[', ']', '…', 12),
                    CASE d.kind
                      WHEN 'matter' THEN (SELECT c.display_name FROM matters m
                                            JOIN clients c ON c.id = m.client_id
                                            WHERE m.id = d.subject_id)
                      WHEN 'note' THEN (SELECT c.display_name FROM notes n
                                          LEFT JOIN matters m ON m.id = n.matter_id
                                          JOIN clients c
                                            ON c.id = COALESCE(n.client_id, m.client_id)
                                          WHERE n.id = d.subject_id)
                      ELSE NULL END
             FROM office_search
             JOIN search_documents d ON d.rowid = office_search.rowid
             WHERE office_search MATCH ?1
             ORDER BY rank, d.kind, d.subject_id
             LIMIT ?2",
            params![expression, limit],
            |row| {
                Ok(OfficeSearchHit {
                    kind: row.get(0)?,
                    subject_id: row.get(1)?,
                    title: row.get(2)?,
                    excerpt: row.get(3)?,
                    client: row.get(4)?,
                })
            },
        )
        .map_err(|error| match error {
            Error::Database(rusqlite::Error::SqliteFailure(_, Some(message)))
                if message.contains("fts5") || message.contains("syntax") =>
            {
                Error::InvalidSearch(message)
            }
            other => other,
        })
    }

    /// People the office may already know, offered for a person to judge.
    ///
    /// A question, never an answer. Nothing is merged, nothing is written, and
    /// an empty result is not a claim that the person is new — only that
    /// nothing obvious matched.
    pub fn possible_client_duplicates(
        &self,
        display_name: &str,
        contacts: &[String],
        exclude_client_id: Option<&str>,
    ) -> Result<Vec<PossiblePerson>> {
        let name = display_name.trim().to_lowercase();
        let mut reasons: BTreeMap<String, Vec<String>> = BTreeMap::new();

        if !name.is_empty() {
            let mut by_name = self.connection.prepare_cached(
                "SELECT DISTINCT c.id, c.display_name
                 FROM clients c
                 LEFT JOIN client_aliases a ON a.client_id = c.id
                 WHERE lower(c.display_name) = ?1 OR lower(a.alias) = ?1",
            )?;
            for row in by_name.query_map(params![name], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })? {
                let (id, existing) = row?;
                reasons
                    .entry(id)
                    .or_default()
                    .push(format!("name: {display_name} / {existing}"));
            }
        }

        for contact in contacts {
            let value = contact.trim();
            if value.is_empty() {
                continue;
            }
            let digits = digits_of(value);
            let mut by_contact = self.connection.prepare_cached(
                "SELECT c.id, ct.value FROM client_contacts ct
                 JOIN clients c ON c.id = ct.client_id
                 WHERE lower(ct.value) = lower(?1)
                    OR (?2 <> '' AND ct.digits = ?2)",
            )?;
            for row in by_contact.query_map(params![value, digits], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })? {
                let (id, existing) = row?;
                reasons
                    .entry(id)
                    .or_default()
                    .push(format!("contact: {value} / {existing}"));
            }
        }

        if let Some(excluded) = exclude_client_id {
            reasons.remove(excluded);
        }

        let mut candidates = Vec::with_capacity(reasons.len());
        for (client_id, mut matched_on) in reasons {
            matched_on.sort();
            matched_on.dedup();
            let Some((display_name, date_of_birth, matters)) = self.query_one(
                "SELECT c.display_name, c.date_of_birth,
                        (SELECT count(*) FROM matters m WHERE m.client_id = c.id)
                 FROM clients c WHERE c.id = ?1",
                params![client_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?
            else {
                continue;
            };
            candidates.push(PossiblePerson {
                client_id,
                display_name,
                date_of_birth,
                matched_on,
                matters,
            });
        }
        candidates.sort_by(|left, right| {
            left.display_name
                .cmp(&right.display_name)
                .then_with(|| left.client_id.cmp(&right.client_id))
        });
        Ok(candidates)
    }

    /// Records a named person's decision about a possible identity match.
    ///
    /// The only way a client is ever tied to an evidence entity. Both `linked`
    /// and `dismissed` are decisions; neither alters the client or the entity,
    /// and there is no third value meaning "the software thinks so".
    pub fn decide_identity_link(&self, proposal: &ProposedIdentityLinkDecision) -> Result<()> {
        self.require_user(&proposal.author_user_id)?;
        self.require_client(&proposal.client_id)?;
        let case = require_text(
            &proposal.evidence_case_id,
            "an identity decision must name the evidence case",
        )?;
        let entity = require_text(
            &proposal.evidence_entity_id,
            "an identity decision must name the evidence entity",
        )?;
        self.connection
            .prepare_cached(
                "INSERT INTO client_evidence_links
                   (id, client_id, evidence_case_id, evidence_entity_id, state, matched_on,
                    author_user_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(client_id, evidence_case_id, evidence_entity_id) DO UPDATE
                   SET state = excluded.state,
                       matched_on = excluded.matched_on,
                       author_user_id = excluded.author_user_id,
                       decided_at = datetime('now')",
            )?
            .execute(params![
                Uuid::now_v7().to_string(),
                proposal.client_id,
                case,
                entity,
                proposal.state.as_str(),
                optional(proposal.matched_on.as_deref()),
                proposal.author_user_id
            ])?;
        Ok(())
    }

    /// What a person already decided about one candidate pair, if anything.
    ///
    /// `None` means nobody has been asked yet, which is the only state in which
    /// the prompt is offered again.
    pub fn identity_link_state(
        &self,
        client_id: &str,
        evidence_case_id: &str,
        evidence_entity_id: &str,
    ) -> Result<Option<IdentityLinkState>> {
        Ok(self
            .query_one(
                "SELECT state FROM client_evidence_links
                 WHERE client_id = ?1 AND evidence_case_id = ?2 AND evidence_entity_id = ?3",
                params![client_id, evidence_case_id, evidence_entity_id],
                |row| row.get::<_, String>(0),
            )?
            .and_then(|state| IdentityLinkState::from_db(&state)))
    }

    /// Kernel entities a person has confirmed are this client.
    pub fn linked_entities(&self, client_id: &str) -> Result<Vec<(String, String)>> {
        self.collect(
            "SELECT evidence_case_id, evidence_entity_id FROM client_evidence_links
             WHERE client_id = ?1 AND state = 'linked'
             ORDER BY evidence_case_id, evidence_entity_id",
            params![client_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
    }

    // ----- office charge templates (`gideon-charge-pack/v1`) ----------------

    /// Saves or updates one office charge template and replaces its ordered element list.
    pub fn save_charge_template(&mut self, proposal: &ProposedChargeTemplate) -> Result<String> {
        self.require_user(&proposal.author_user_id)?;
        let jurisdiction = require_text(
            &proposal.jurisdiction,
            "a charge template must name a jurisdiction",
        )?;
        let label = require_text(&proposal.label, "a charge template must name the offense")?;
        let citation = optional_text(proposal.citation.as_deref());
        let default_grade = optional_text(proposal.default_grade.as_deref());
        let pattern_ref = optional_text(proposal.pattern_instruction_ref.as_deref());
        let effective_from = match optional_text(proposal.effective_from.as_deref()) {
            Some(date) => Some(CivilDate::require(&date)?.to_text()),
            None => None,
        };
        let effective_until = match optional_text(proposal.effective_until.as_deref()) {
            Some(date) => Some(CivilDate::require(&date)?.to_text()),
            None => None,
        };
        let notes = optional_text(proposal.notes.as_deref());
        let elements: Vec<String> = proposal
            .elements
            .iter()
            .map(|e| e.trim().to_owned())
            .filter(|e| !e.is_empty())
            .collect();
        if elements.is_empty() {
            return Err(Error::InvalidRecord(
                "a charge template must contain at least one element".to_owned(),
            ));
        }

        let tx = self.connection.transaction()?;
        let existing_id: Option<String> = tx
            .prepare_cached(
                "SELECT id FROM charge_templates
                 WHERE jurisdiction = ?1 AND label = ?2
                   AND COALESCE(citation, '') = COALESCE(?3, '')
                   AND COALESCE(effective_from, '') = COALESCE(?4, '')",
            )?
            .query_row(
                params![jurisdiction, label, citation, effective_from],
                |row| row.get(0),
            )
            .optional()?;

        let template_id = if let Some(existing) = existing_id {
            tx.prepare_cached(
                "UPDATE charge_templates
                    SET default_grade = ?2,
                        pattern_instruction_ref = ?3,
                        effective_until = ?4,
                        notes = ?5
                  WHERE id = ?1",
            )?
            .execute(params![
                existing,
                default_grade,
                pattern_ref,
                effective_until,
                notes
            ])?;
            tx.prepare_cached("DELETE FROM charge_template_elements WHERE template_id = ?1")?
                .execute(params![existing])?;
            existing
        } else {
            let id = supplied_or_generated(proposal.id.as_deref());
            tx.prepare_cached(
                "INSERT INTO charge_templates
                   (id, jurisdiction, label, citation, default_grade, pattern_instruction_ref,
                    effective_from, effective_until, notes, author_user_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?
            .execute(params![
                id,
                jurisdiction,
                label,
                citation,
                default_grade,
                pattern_ref,
                effective_from,
                effective_until,
                notes,
                proposal.author_user_id,
            ])?;
            id
        };

        for (idx, text) in elements.iter().enumerate() {
            let el_id = Uuid::now_v7().to_string();
            let ordinal = i64::try_from(idx + 1).unwrap_or(i64::MAX);
            tx.prepare_cached(
                "INSERT INTO charge_template_elements (id, template_id, ordinal, text)
                 VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![el_id, template_id, ordinal, text])?;
        }
        tx.commit()?;
        Ok(template_id)
    }

    /// Lists saved office charge templates, optionally filtered by jurisdiction (case-insensitive).
    pub fn list_charge_templates(
        &self,
        jurisdiction: Option<&str>,
    ) -> Result<Vec<ChargeTemplateView>> {
        let filter = optional_text(jurisdiction);
        let heads = self.collect(
            "SELECT t.id, t.jurisdiction, t.label, t.citation, t.default_grade,
                    t.pattern_instruction_ref, t.effective_from, t.effective_until,
                    t.notes, u.display_name
             FROM charge_templates t
             JOIN users u ON u.id = t.author_user_id
             WHERE (?1 IS NULL OR lower(t.jurisdiction) = lower(?1))
             ORDER BY t.jurisdiction, t.label, COALESCE(t.effective_from, '')",
            params![filter],
            |row| {
                Ok(ChargeTemplateView {
                    id: row.get(0)?,
                    jurisdiction: row.get(1)?,
                    label: row.get(2)?,
                    citation: row.get(3)?,
                    default_grade: row.get(4)?,
                    pattern_instruction_ref: row.get(5)?,
                    effective_from: row.get(6)?,
                    effective_until: row.get(7)?,
                    notes: row.get(8)?,
                    elements: Vec::new(),
                    author: row.get(9)?,
                })
            },
        )?;
        let mut out = Vec::with_capacity(heads.len());
        for mut template in heads {
            template.elements = self.collect(
                "SELECT ordinal, text FROM charge_template_elements
                 WHERE template_id = ?1 ORDER BY ordinal ASC",
                params![template.id],
                |row| {
                    Ok(ChargeTemplateElementRow {
                        ordinal: row.get::<_, i64>(0)? as u32,
                        text: row.get(1)?,
                    })
                },
            )?;
            out.push(template);
        }
        Ok(out)
    }

    /// Removes one saved office charge template by identifier.
    pub fn delete_charge_template(&self, template_id: &str) -> Result<()> {
        let deleted = self
            .connection
            .prepare_cached("DELETE FROM charge_templates WHERE id = ?1")?
            .execute(params![template_id])?;
        if deleted == 0 {
            return Err(Error::NotFound {
                kind: "charge_template",
                id: template_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Imports a shareable `gideon-charge-pack/v1` JSON pack into the office store.
    pub fn import_charge_template_pack(
        &mut self,
        pack: &ChargeTemplatePack,
        author_user_id: &str,
    ) -> Result<usize> {
        if pack.schema.trim() != CHARGE_TEMPLATE_PACK_SCHEMA {
            return Err(Error::InvalidRecord(format!(
                "unsupported charge pack schema `{}`; expected `{CHARGE_TEMPLATE_PACK_SCHEMA}`",
                pack.schema
            )));
        }
        let jurisdiction = require_text(
            &pack.jurisdiction,
            "a charge template pack must name a jurisdiction",
        )?;
        let mut imported = 0usize;
        for entry in &pack.templates {
            self.save_charge_template(&ProposedChargeTemplate {
                id: None,
                jurisdiction: jurisdiction.clone(),
                label: entry.label.clone(),
                citation: entry.citation.clone(),
                default_grade: entry.default_grade.clone(),
                pattern_instruction_ref: entry.pattern_instruction_ref.clone(),
                effective_from: entry.effective_from.clone(),
                effective_until: entry.effective_until.clone(),
                notes: entry.notes.clone(),
                elements: entry.elements.clone(),
                author_user_id: author_user_id.to_owned(),
            })?;
            imported += 1;
        }
        Ok(imported)
    }

    /// Exports saved office charge templates as a `gideon-charge-pack/v1` document.
    pub fn export_charge_template_pack(
        &self,
        jurisdiction: Option<&str>,
        pack_name: &str,
    ) -> Result<ChargeTemplatePack> {
        let templates = self.list_charge_templates(jurisdiction)?;
        let resolved_jurisdiction = optional_text(jurisdiction)
            .or_else(|| templates.first().map(|t| t.jurisdiction.clone()))
            .unwrap_or_else(|| "OFFICE".to_owned());
        let today = self.today()?;
        Ok(ChargeTemplatePack {
            schema: CHARGE_TEMPLATE_PACK_SCHEMA.to_owned(),
            jurisdiction: resolved_jurisdiction,
            pack_name: pack_name.trim().to_owned(),
            compiled_on: Some(today),
            disclaimer: Some(
                "Verify the statute and pattern jury instruction in effect on the alleged date of offense before filing or trial."
                    .to_owned(),
            ),
            templates: templates
                .into_iter()
                .map(|t| ChargeTemplateEntry {
                    label: t.label,
                    citation: t.citation,
                    default_grade: t.default_grade,
                    pattern_instruction_ref: t.pattern_instruction_ref,
                    effective_from: t.effective_from,
                    effective_until: t.effective_until,
                    notes: t.notes,
                    elements: t.elements.into_iter().map(|e| e.text).collect(),
                })
                .collect(),
        })
    }

    // ----- Amsterdam / NLADA procedural stage checklists --------------------

    /// Returns the default Amsterdam *Trial Manual 5* / NLADA procedural stage
    /// checklist pack. Offices can export, customize, and re-import this JSON pack.
    #[must_use]
    pub fn default_amsterdam_checklist_pack() -> ChecklistStagePack {
        let item = |label: &str, mention: Option<MentionTag>| ChecklistStageItemEntry {
            label: label.to_owned(),
            suggested_mention: mention,
        };
        ChecklistStagePack {
            schema: CHECKLIST_PACK_SCHEMA.to_owned(),
            pack_name: "Amsterdam Trial Manual / NLADA Defense Procedural Stages".to_owned(),
            stages: vec![
                ChecklistStageEntry {
                    stage_key: "initial_interview_bail".to_owned(),
                    stage_label: "Initial Interview & Bail".to_owned(),
                    items: vec![
                        item(
                            "Confirm interpreter / preferred language needs and communication accommodations",
                            None,
                        ),
                        item(
                            "Gather bail & pretrial release ties (residence, employment, family, supervision contacts)",
                            Some(MentionTag::SocialWork),
                        ),
                        item(
                            "Check custody holds, detainers, warrants, and calculate exact booking date for credit",
                            None,
                        ),
                        item(
                            "Screen immigration status & collateral consequences (Padilla) before any plea discussion",
                            Some(MentionTag::Immigration),
                        ),
                        item(
                            "Document any arrest injuries, custodial mistreatment, or urgent medical/mental-health needs",
                            Some(MentionTag::SocialWork),
                        ),
                        item(
                            "Advise client on right to silence, recorded jail calls, and preservation of rights",
                            None,
                        ),
                    ],
                },
                ChecklistStageEntry {
                    stage_key: "investigation_preservation".to_owned(),
                    stage_label: "Investigation & Preservation".to_owned(),
                    items: vec![
                        item(
                            "Send preservation letters for ephemeral recordings (911/CAD audio, private CCTV, BWC/dashcam)",
                            Some(MentionTag::Investigator),
                        ),
                        item(
                            "Identify defense/alibi witnesses and assign prompt field interviews",
                            Some(MentionTag::Investigator),
                        ),
                        item(
                            "Inspect/photograph scene conditions, lighting, sightlines, and physical measurements",
                            Some(MentionTag::Investigator),
                        ),
                        item(
                            "Request client medical, treatment, or mitigation records where relevant",
                            Some(MentionTag::SocialWork),
                        ),
                    ],
                },
                ChecklistStageEntry {
                    stage_key: "discovery_brady".to_owned(),
                    stage_label: "Discovery & Brady Inventory".to_owned(),
                    items: vec![
                        item(
                            "Serve formal discovery demand and witness list demand",
                            None,
                        ),
                        item(
                            "Demand Brady / Giglio material (impeachment, officer discipline, promises to witnesses)",
                            None,
                        ),
                        item(
                            "Audit received media for missing camera angles, CAD logs, lab notes, or proprietary formats",
                            Some(MentionTag::Investigator),
                        ),
                        item(
                            "Confirm protective-order / redaction flags before sharing any discovery copy with client",
                            None,
                        ),
                    ],
                },
                ChecklistStageEntry {
                    stage_key: "pretrial_motions".to_owned(),
                    stage_label: "Pretrial & Suppression Motions".to_owned(),
                    items: vec![
                        item(
                            "Evaluate Fourth Amendment stop, detention duration (Rodriguez), and search/warrant issues",
                            None,
                        ),
                        item(
                            "Evaluate Fifth/Sixth Amendment statements, Miranda warnings, and invocation of counsel",
                            None,
                        ),
                        item(
                            "Evaluate eyewitness identification / show-up / photo array reliability",
                            None,
                        ),
                        item(
                            "Check charging-instrument sufficiency, venue, statute of limitations, and speedy trial dates",
                            None,
                        ),
                        item(
                            "Flag expert / Daubert / Frye or lab-analyst confrontation demands and notice deadlines",
                            Some(MentionTag::Supervisor),
                        ),
                    ],
                },
                ChecklistStageEntry {
                    stage_key: "plea_collateral".to_owned(),
                    stage_label: "Plea & Collateral Counseling".to_owned(),
                    items: vec![
                        item(
                            "Communicate every formal prosecution offer promptly and record client decision",
                            None,
                        ),
                        item(
                            "Verify offense-date statute, sentencing grid, mandatory minimums, and prior-conviction score",
                            None,
                        ),
                        item(
                            "Confirm immigration, housing, licensing, firearm, and registration consequences",
                            Some(MentionTag::Immigration),
                        ),
                        item(
                            "Review credit-for-time-served calculation against custody periods before plea/sentencing",
                            None,
                        ),
                    ],
                },
                ChecklistStageEntry {
                    stage_key: "sentencing_post_conviction".to_owned(),
                    stage_label: "Sentencing & Post-Conviction".to_owned(),
                    items: vec![
                        item(
                            "Prepare mitigation packet, support letters, and alternative-to-incarceration plan",
                            Some(MentionTag::SocialWork),
                        ),
                        item(
                            "Verify judgment credit days match actual custody periods and check concurrency language",
                            None,
                        ),
                        item(
                            "Advise client of appellate rights (Roe v. Flores-Ortega) and record election in writing",
                            None,
                        ),
                        item(
                            "Calendar statutory Notice of Appeal, withdraw-plea, and restitution/review deadlines",
                            Some(MentionTag::Supervisor),
                        ),
                    ],
                },
            ],
        }
    }

    /// Seeds default Amsterdam/NLADA stage templates if the office has none yet.
    pub fn seed_default_checklist_templates(&mut self, author_user_id: &str) -> Result<usize> {
        let count: i64 = self.connection.query_row(
            "SELECT count(*) FROM checklist_stage_templates",
            [],
            |row| row.get(0),
        )?;
        if count > 0 {
            return Ok(0);
        }
        let pack = Self::default_amsterdam_checklist_pack();
        self.import_checklist_template_pack(&pack, author_user_id)
    }

    /// Imports an office-customized `gideon-checklist-pack/v1` JSON stage pack,
    /// replacing any stages present in the pack with the pack's ordered items.
    pub fn import_checklist_template_pack(
        &mut self,
        pack: &ChecklistStagePack,
        author_user_id: &str,
    ) -> Result<usize> {
        if pack.schema.trim() != CHECKLIST_PACK_SCHEMA {
            return Err(Error::InvalidRecord(format!(
                "unsupported checklist pack schema `{}`; expected `{CHECKLIST_PACK_SCHEMA}`",
                pack.schema
            )));
        }
        self.require_user(author_user_id)?;
        let tx = self.connection.transaction()?;
        let mut inserted = 0usize;
        for (stage_idx, stage) in pack.stages.iter().enumerate() {
            let stage_key = require_text(&stage.stage_key, "checklist stage must have a key")?;
            let stage_label =
                require_text(&stage.stage_label, "checklist stage must have a label")?;
            let stage_ordinal = i64::try_from(stage_idx + 1).unwrap_or(i64::MAX);
            tx.prepare_cached("DELETE FROM checklist_stage_templates WHERE stage_key = ?1")?
                .execute(params![stage_key])?;
            for (item_idx, item) in stage.items.iter().enumerate() {
                let label = require_text(&item.label, "checklist item must have a label")?;
                let id = Uuid::now_v7().to_string();
                let item_ordinal = i64::try_from(item_idx + 1).unwrap_or(i64::MAX);
                tx.prepare_cached(
                    "INSERT INTO checklist_stage_templates
                       (id, stage_key, stage_label, stage_ordinal, item_ordinal,
                        label, suggested_mention, author_user_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )?
                .execute(params![
                    id,
                    stage_key,
                    stage_label,
                    stage_ordinal,
                    item_ordinal,
                    label,
                    item.suggested_mention.map(MentionTag::as_str),
                    author_user_id,
                ])?;
                inserted += 1;
            }
        }
        tx.commit()?;
        Ok(inserted)
    }

    /// Exports the office's procedural checklist stages as a shareable JSON pack.
    pub fn export_checklist_template_pack(&self, pack_name: &str) -> Result<ChecklistStagePack> {
        let stages = self.list_checklist_templates()?;
        Ok(ChecklistStagePack {
            schema: CHECKLIST_PACK_SCHEMA.to_owned(),
            pack_name: pack_name.trim().to_owned(),
            stages: stages
                .into_iter()
                .map(|stage| ChecklistStageEntry {
                    stage_key: stage.stage_key,
                    stage_label: stage.stage_label,
                    items: stage
                        .items
                        .into_iter()
                        .map(|item| ChecklistStageItemEntry {
                            label: item.label,
                            suggested_mention: item
                                .suggested_mention
                                .as_deref()
                                .and_then(MentionTag::from_db),
                        })
                        .collect(),
                })
                .collect(),
        })
    }

    /// Lists all configured procedural checklist stage templates in order.
    pub fn list_checklist_templates(&self) -> Result<Vec<ChecklistStageTemplateView>> {
        let rows = self.collect(
            "SELECT id, stage_key, stage_label, stage_ordinal, item_ordinal,
                    label, suggested_mention
             FROM checklist_stage_templates
             ORDER BY stage_ordinal ASC, item_ordinal ASC",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)? as u32,
                    row.get::<_, i64>(4)? as u32,
                    row.get::<_, String>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            },
        )?;
        let mut stages: Vec<ChecklistStageTemplateView> = Vec::new();
        for (id, stage_key, stage_label, stage_ordinal, item_ordinal, label, suggested_mention) in
            rows
        {
            if let Some(current) = stages.last_mut().filter(|s| s.stage_key == stage_key) {
                current.items.push(ChecklistStageItemTemplateRow {
                    id,
                    item_ordinal,
                    label,
                    suggested_mention,
                });
            } else {
                stages.push(ChecklistStageTemplateView {
                    stage_key,
                    stage_label,
                    stage_ordinal,
                    items: vec![ChecklistStageItemTemplateRow {
                        id,
                        item_ordinal,
                        label,
                        suggested_mention,
                    }],
                });
            }
        }
        Ok(stages)
    }

    /// Applies one procedural checklist stage template to a matter (opt-in,
    /// idempotent per `(matter_id, stage_key, label)` so re-applying never duplicates rows).
    pub fn apply_checklist_stage_to_matter(
        &mut self,
        matter_id: &str,
        stage_key: &str,
        actor_user_id: &str,
    ) -> Result<usize> {
        self.matter_client(matter_id)?;
        self.require_user(actor_user_id)?;
        let today = self.today()?;
        let templates = self.collect(
            "SELECT stage_label, item_ordinal, label, suggested_mention
             FROM checklist_stage_templates
             WHERE stage_key = ?1
             ORDER BY item_ordinal ASC",
            params![stage_key],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )?;
        if templates.is_empty() {
            return Err(Error::NotFound {
                kind: "checklist_stage_template",
                id: stage_key.to_owned(),
            });
        }
        let tx = self.connection.transaction()?;
        let mut added = 0usize;
        for (stage_label, ordinal, label, suggested_mention) in templates {
            let exists = tx
                .prepare_cached(
                    "SELECT 1 FROM matter_checklist_items
                     WHERE matter_id = ?1 AND stage_key = ?2 AND label = ?3 LIMIT 1",
                )?
                .query_row(params![matter_id, stage_key, label], |_| Ok(()))
                .optional()?
                .is_some();
            if exists {
                continue;
            }
            let id = Uuid::now_v7().to_string();
            tx.prepare_cached(
                "INSERT INTO matter_checklist_items
                   (id, matter_id, stage_key, stage_label, ordinal, label,
                    status, note, suggested_mention, actor_user_id, updated_on)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'open', NULL, ?7, ?8, ?9)",
            )?
            .execute(params![
                id,
                matter_id,
                stage_key,
                stage_label,
                ordinal,
                label,
                suggested_mention,
                actor_user_id,
                today,
            ])?;
            added += 1;
        }
        tx.commit()?;
        Ok(added)
    }

    /// Adds a single custom procedural checklist item to a matter.
    pub fn add_checklist_item(&self, proposal: &ProposedChecklistItem) -> Result<String> {
        self.matter_client(&proposal.matter_id)?;
        self.require_user(&proposal.actor_user_id)?;
        let stage_key = require_text(&proposal.stage_key, "checklist item needs a stage key")?;
        let stage_label =
            require_text(&proposal.stage_label, "checklist item needs a stage label")?;
        let label = require_text(&proposal.label, "checklist item must say what to check")?;
        let updated_on = match optional_text(proposal.updated_on.as_deref()) {
            Some(date) => CivilDate::require(&date)?.to_text(),
            None => self.today()?,
        };
        let next_ordinal: i64 = self.connection.query_row(
            "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM matter_checklist_items
             WHERE matter_id = ?1 AND stage_key = ?2",
            params![proposal.matter_id, stage_key],
            |row| row.get(0),
        )?;
        let id = Uuid::now_v7().to_string();
        self.connection
            .prepare_cached(
                "INSERT INTO matter_checklist_items
                   (id, matter_id, stage_key, stage_label, ordinal, label,
                    status, note, suggested_mention, actor_user_id, updated_on)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?
            .execute(params![
                id,
                proposal.matter_id,
                stage_key,
                stage_label,
                next_ordinal,
                label,
                proposal.status.as_str(),
                optional_text(proposal.note.as_deref()),
                proposal.suggested_mention.map(MentionTag::as_str),
                proposal.actor_user_id,
                updated_on,
            ])?;
        Ok(id)
    }

    /// Updates a procedural checklist item's status (`open`, `done`, `not_applicable`)
    /// and optional short procedural note, recording who updated it and when.
    pub fn set_checklist_item_status(
        &self,
        item_id: &str,
        status: ChecklistItemStatus,
        note: Option<&str>,
        actor_user_id: &str,
    ) -> Result<()> {
        self.require_user(actor_user_id)?;
        let today = self.today()?;
        let updated = self
            .connection
            .prepare_cached(
                "UPDATE matter_checklist_items
                    SET status = ?2,
                        note = COALESCE(?3, note),
                        actor_user_id = ?4,
                        updated_on = ?5
                  WHERE id = ?1",
            )?
            .execute(params![
                item_id,
                status.as_str(),
                optional_text(note),
                actor_user_id,
                today,
            ])?;
        if updated == 0 {
            return Err(Error::NotFound {
                kind: "matter_checklist_item",
                id: item_id.to_owned(),
            });
        }
        Ok(())
    }

    /// Returns all procedural checklist items attached to a matter, ordered by
    /// stage template order and item ordinal. Reports raw statuses only — never
    /// computes completion scores or percentages.
    pub fn matter_checklist(&self, matter_id: &str) -> Result<Vec<MatterChecklistItemRow>> {
        self.matter_client(matter_id)?;
        self.collect(
            "SELECT i.id, i.matter_id, i.stage_key, i.stage_label, i.ordinal,
                    i.label, i.status, i.note, i.suggested_mention,
                    u.display_name, i.updated_on
             FROM matter_checklist_items i
             JOIN users u ON u.id = i.actor_user_id
             LEFT JOIN (
                 SELECT stage_key, MIN(stage_ordinal) AS ord
                 FROM checklist_stage_templates
                 GROUP BY stage_key
             ) t ON t.stage_key = i.stage_key
             WHERE i.matter_id = ?1
             ORDER BY COALESCE(t.ord, 9999) ASC, i.stage_key ASC, i.ordinal ASC, i.id ASC",
            params![matter_id],
            |row| {
                Ok(MatterChecklistItemRow {
                    id: row.get(0)?,
                    matter_id: row.get(1)?,
                    stage_key: row.get(2)?,
                    stage_label: row.get(3)?,
                    ordinal: row.get::<_, i64>(4)? as u32,
                    label: row.get(5)?,
                    status: row.get(6)?,
                    note: row.get(7)?,
                    suggested_mention: row.get(8)?,
                    updated_by: row.get(9)?,
                    updated_on: row.get(10)?,
                })
            },
        )
    }

    // ----- holistic `@mention` triage queue ---------------------------------

    /// Returns current (non-superseded) office notes carrying role `@mentions`
    /// (`@investigator`, `@socialwork`, `@immigration`, `@supervisor`),
    /// optionally filtered to one role tag and/or active matters.
    pub fn open_mention_triage(
        &self,
        tag: Option<MentionTag>,
        active_matters_only: bool,
    ) -> Result<Vec<MentionTriageRow>> {
        let tag_filter = tag.map(MentionTag::as_str);
        self.collect(
            "SELECT n.id,
                    nm.tag,
                    CASE
                        WHEN n.matter_id IS NOT NULL THEN 'matter'
                        WHEN n.appearance_id IS NOT NULL THEN 'appearance'
                        ELSE 'client'
                    END AS scope,
                    COALESCE(c_direct.id, c_matter.id, c_app.id) AS client_id,
                    COALESCE(c_direct.display_name, c_matter.display_name, c_app.display_name) AS client_name,
                    m.id,
                    m.caption,
                    m.court_number,
                    m.status,
                    n.appearance_id,
                    COALESCE(n.occurred_on, substr(n.created_at, 1, 10)) AS eff_date,
                    n.body,
                    u.display_name
             FROM note_mentions nm
             JOIN notes n ON n.id = nm.note_id
             JOIN users u ON u.id = n.author_user_id
             LEFT JOIN clients c_direct ON c_direct.id = n.client_id
             LEFT JOIN matters m ON m.id = n.matter_id
             LEFT JOIN clients c_matter ON c_matter.id = m.client_id
             LEFT JOIN appearances a ON a.id = n.appearance_id
             LEFT JOIN clients c_app ON c_app.id = a.client_id
             WHERE NOT EXISTS (
                 SELECT 1 FROM notes newer WHERE newer.supersedes_note_id = n.id
             )
               AND (?1 IS NULL OR nm.tag = ?1)
               AND (?2 = 0 OR m.id IS NULL OR m.status IN ('open', 'pending_appointment', 'diversion_supervision', 'post_conviction', 'on_appeal'))
             ORDER BY eff_date DESC, n.created_at DESC, nm.tag ASC",
            params![tag_filter, i64::from(active_matters_only)],
            |row| {
                Ok(MentionTriageRow {
                    note_id: row.get(0)?,
                    tag: row.get(1)?,
                    scope: row.get(2)?,
                    client_id: row.get(3)?,
                    client_name: row.get(4)?,
                    matter_id: row.get(5)?,
                    matter_caption: row.get(6)?,
                    court_number: row.get(7)?,
                    matter_status: row.get(8)?,
                    appearance_id: row.get(9)?,
                    date: row.get(10)?,
                    body: row.get(11)?,
                    author: row.get(12)?,
                })
            },
        )
    }

    // ----- shared read plumbing --------------------------------------------

    fn collect<T, P, F>(&self, sql: &str, parameters: P, map: F) -> Result<Vec<T>>
    where
        P: rusqlite::Params,
        F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    {
        self.connection
            .prepare_cached(sql)?
            .query_map(parameters, map)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }
}

// ----- free helpers --------------------------------------------------------

/// One version of a note, as it is about to be written.
///
/// A note carries enough fields that passing them positionally invites the
/// silent mix-up this struct exists to prevent.
struct NoteVersion<'a> {
    id: &'a str,
    scope: NoteScope,
    subject_id: &'a str,
    body: &'a str,
    version: u32,
    supersedes: Option<&'a str>,
    author_user_id: &'a str,
    kind: Option<NoteKind>,
    occurred_on: Option<&'a str>,
}

fn require_text(value: &str, complaint: &str) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidRecord(complaint.to_owned()));
    }
    Ok(trimmed.to_owned())
}

fn supplied_or_generated(supplied: Option<&str>) -> String {
    match supplied.map(str::trim) {
        Some(id) if !id.is_empty() => id.to_owned(),
        _ => Uuid::now_v7().to_string(),
    }
}

fn optional(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// A language as a person named it, or nothing.
///
/// Not a vocabulary: an office serves whoever walks in, and a `CHECK` over a
/// list of languages would refuse a real answer. Blank is nothing, and a value
/// too long to be a language name is refused rather than stored.
fn optional_language(value: Option<&str>) -> Result<Option<String>> {
    match value.map(str::trim) {
        Some(text) if !text.is_empty() => {
            if text.len() > 64 {
                return Err(Error::InvalidRecord(
                    "a preferred language is a name, not a description".to_owned(),
                ));
            }
            Ok(Some(text.to_owned()))
        }
        _ => Ok(None),
    }
}

fn optional_text(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

fn optional_date(value: Option<&str>) -> Result<Option<String>> {
    match value.map(str::trim) {
        Some(text) if !text.is_empty() => Ok(Some(CivilDate::require(text)?.to_text())),
        _ => Ok(None),
    }
}

/// Turns what a person typed into a full-text expression.
///
/// Every term becomes a quoted literal, so a hyphen in a case number is a
/// hyphen and a parenthesis in a phone number is a parenthesis rather than a
/// grouping operator. Bare uppercase `AND`, `OR` and `NOT` are kept as
/// operators, and a trailing `*` still means a prefix, so the two things a
/// person might reasonably expect to work still do. An unbalanced quote is
/// searched for as a quote instead of failing.
fn fts_query(query: &str) -> String {
    let mut terms: Vec<String> = Vec::new();
    for token in query.split_whitespace() {
        if matches!(token, "AND" | "OR" | "NOT") {
            terms.push(token.to_owned());
            continue;
        }
        let (stem, prefix) = token
            .strip_suffix('*')
            .map_or((token, ""), |stem| (stem, "*"));
        let literal = stem.trim_matches('"').replace('"', "\"\"");
        if literal.is_empty() {
            continue;
        }
        terms.push(format!("\"{literal}\"{prefix}"));
    }
    if terms.is_empty() {
        // Everything the person typed was punctuation. Search for it whole
        // rather than for nothing at all.
        return format!("\"{}\"", query.replace('"', "\"\""));
    }
    terms.join(" ")
}

/// The digits of a contact value, which is how an unpunctuated query finds a
/// punctuated number.
fn digits_of(value: &str) -> String {
    value.chars().filter(char::is_ascii_digit).collect()
}

/// The role mentions a note calls on, read out of its own text.
fn mentions_in(body: &str) -> Vec<MentionTag> {
    let mut found: Vec<MentionTag> = Vec::new();
    for (index, _) in body.match_indices('@') {
        let rest = &body[index + 1..];
        let word: String = rest
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_lowercase();
        if let Some(tag) = MentionTag::from_db(&word)
            && !found.contains(&tag)
        {
            found.push(tag);
        }
    }
    found
}

fn insert_contact(
    connection: &Connection,
    client_id: &str,
    proposal: &ProposedClientContact,
) -> Result<String> {
    let value = require_text(&proposal.value, "a contact must have a value")?;
    let digits = proposal
        .kind
        .is_dialable()
        .then(|| digits_of(&value))
        .filter(|digits| !digits.is_empty());
    let id = Uuid::now_v7().to_string();
    connection
        .prepare_cached(
            "INSERT INTO client_contacts (id, client_id, kind, value, digits, label, is_primary)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![
            id,
            client_id,
            proposal.kind.as_str(),
            value,
            digits,
            optional(proposal.label.as_deref()),
            i64::from(proposal.is_primary)
        ])?;
    Ok(id)
}

fn map_appearance_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<AppearanceSummary> {
    Ok(AppearanceSummary {
        id: row.get(0)?,
        date: row.get(1)?,
        time: row.get(2)?,
        appearance_type: row.get(3)?,
        court: row.get(4)?,
        matters_covered: row.get(5)?,
        outcome: row.get(6)?,
    })
}

fn map_note(row: &rusqlite::Row<'_>) -> rusqlite::Result<NoteEntry> {
    let client: Option<String> = row.get(1)?;
    let matter: Option<String> = row.get(2)?;
    let appearance: Option<String> = row.get(3)?;
    let (scope, subject_id) = match (client, matter, appearance) {
        (Some(id), _, _) => (NoteScope::Client, id),
        (_, Some(id), _) => (NoteScope::Matter, id),
        (_, _, Some(id)) => (NoteScope::Appearance, id),
        _ => (NoteScope::Client, String::new()),
    };
    Ok(NoteEntry {
        id: row.get(0)?,
        scope: scope.as_str().to_owned(),
        subject_id,
        body: row.get(4)?,
        version: row.get(5)?,
        supersedes_note_id: row.get(6)?,
        author: row.get(7)?,
        created_at: row.get(8)?,
        kind: row.get(9)?,
        occurred_on: row.get(10)?,
        mentions: Vec::new(),
    })
}

/// Days held in one custody period, both ends counted.
///
/// A person booked and released the same day was held one day. An open period
/// runs to the measuring date; one that has not begun yet counts nothing.
fn days_held(began_on: &str, ended_on: Option<&str>, measuring: CivilDate) -> u32 {
    let Some(began) = CivilDate::parse(began_on) else {
        return 0;
    };
    let last = ended_on.and_then(CivilDate::parse).unwrap_or(measuring);
    u32::try_from(began.days_until(last) + 1).unwrap_or(0)
}

impl OfficeStore {
    /// Persists a cross-database operation intent before executing it against
    /// a sibling database.
    pub fn record_cross_db_operation(
        &self,
        kind: &str,
        payload_json: &str,
    ) -> Result<CrossDbOperation> {
        let kind = kind.trim();
        if kind.is_empty() {
            return Err(Error::InvalidRecord(
                "cross-database operation kind cannot be empty".to_owned(),
            ));
        }
        if payload_json.trim().is_empty() {
            return Err(Error::InvalidRecord(
                "cross-database operation payload cannot be empty".to_owned(),
            ));
        }
        let id = format!("xdb-{}", Uuid::now_v7());
        self.connection.execute(
            "INSERT INTO cross_db_operations (id, kind, payload_json, status, attempts)
             VALUES (?1, ?2, ?3, 'pending', 0)",
            params![id, kind, payload_json],
        )?;
        self.cross_db_operation(&id)
    }

    /// Reads one persisted cross-database operation by identifier.
    pub fn cross_db_operation(&self, id: &str) -> Result<CrossDbOperation> {
        let mut statement = self.connection.prepare_cached(
            "SELECT id, kind, payload_json, status, attempts, last_error, created_at, updated_at
             FROM cross_db_operations
             WHERE id = ?1",
        )?;
        statement
            .query_row(params![id], |row| {
                Ok(CrossDbOperation {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    payload_json: row.get(2)?,
                    status: row.get(3)?,
                    attempts: row.get(4)?,
                    last_error: row.get(5)?,
                    created_at: row.get(6)?,
                    updated_at: row.get(7)?,
                })
            })
            .optional()?
            .ok_or_else(|| Error::NotFound {
                kind: "cross_db_operation",
                id: id.to_owned(),
            })
    }

    /// Lists all unresolved (`pending` or `failed`) cross-database operations,
    /// oldest first, so a coordinator can retry them in order.
    pub fn unresolved_cross_db_operations(&self) -> Result<Vec<CrossDbOperation>> {
        let mut statement = self.connection.prepare_cached(
            "SELECT id, kind, payload_json, status, attempts, last_error, created_at, updated_at
             FROM cross_db_operations
             WHERE status IN ('pending', 'failed')
             ORDER BY created_at ASC, id ASC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(CrossDbOperation {
                id: row.get(0)?,
                kind: row.get(1)?,
                payload_json: row.get(2)?,
                status: row.get(3)?,
                attempts: row.get(4)?,
                last_error: row.get(5)?,
                created_at: row.get(6)?,
                updated_at: row.get(7)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Error::from)
    }

    /// Marks one cross-database operation completed after both sides agree.
    pub fn mark_cross_db_operation_completed(&self, id: &str) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE cross_db_operations
             SET status = 'completed',
                 attempts = attempts + 1,
                 last_error = NULL,
                 updated_at = datetime('now')
             WHERE id = ?1",
            params![id],
        )?;
        if changed == 0 {
            return Err(Error::NotFound {
                kind: "cross_db_operation",
                id: id.to_owned(),
            });
        }
        Ok(())
    }

    /// Records a failed attempt on one cross-database operation so it remains
    /// visible and retryable on restart.
    pub fn mark_cross_db_operation_failed(&self, id: &str, error: &str) -> Result<()> {
        let changed = self.connection.execute(
            "UPDATE cross_db_operations
             SET status = 'failed',
                 attempts = attempts + 1,
                 last_error = ?2,
                 updated_at = datetime('now')
             WHERE id = ?1",
            params![id, error],
        )?;
        if changed == 0 {
            return Err(Error::NotFound {
                kind: "cross_db_operation",
                id: id.to_owned(),
            });
        }
        Ok(())
    }
}

/// Every assignment role, for a chooser.
pub const ASSIGNMENT_ROLES: [AssignmentRole; 6] = [
    AssignmentRole::Attorney,
    AssignmentRole::SecondChair,
    AssignmentRole::Investigator,
    AssignmentRole::Paralegal,
    AssignmentRole::SocialWorker,
    AssignmentRole::Supervisor,
];

/// Every contact kind, for a chooser.
pub const CONTACT_KINDS: [ContactKind; 5] = [
    ContactKind::Phone,
    ContactKind::Email,
    ContactKind::Address,
    ContactKind::Emergency,
    ContactKind::Other,
];

/// Alerts a defender raises often enough to offer as one keystroke.
///
/// A starting list for a chooser, never a limit: an alert is free text.
pub const ALERT_SUGGESTIONS: [&str; 6] = [
    "Habitual eligible",
    "Immigration",
    "On probation/parole",
    "Hold/detainer",
    "Interpreter needed",
    "Competency",
];

/// Every role a user may hold, mirroring the `CHECK` in migration 0001.
pub const USER_ROLES: [&str; 6] = [
    "attorney",
    "investigator",
    "paralegal",
    "social_worker",
    "supervisor",
    "administrator",
];

/// Languages a defender office meets before it meets any others.
///
/// A starting list for a chooser, never a limit: any typed language is
/// accepted, and [`OfficeStore::client_languages`] puts the office's own
/// answers ahead of this list once it has any.
pub const COMMON_LANGUAGES: [&str; 12] = [
    "English",
    "Spanish",
    "Vietnamese",
    "Mandarin",
    "Cantonese",
    "Arabic",
    "Somali",
    "Haitian Creole",
    "Russian",
    "Korean",
    "Tagalog",
    "American Sign Language",
];

#[cfg(test)]
mod schema {
    use super::*;
    use crate::fixture::OfficeFixture;

    /// The fixture anchors on a fixed Monday so nothing here changes overnight.
    const ANCHOR: &str = "2026-08-31";

    fn seeded() -> OfficeStore {
        let mut store = OfficeStore::in_memory().expect("in-memory store");
        OfficeFixture::MisdemeanorDocket
            .seed_from(&mut store, ANCHOR)
            .expect("seed the misdemeanor docket");
        store
    }

    /// These tests bypass the `OfficeStore` API on purpose. They assert what
    /// the *migrations* enforce, so the guarantee survives a future caller that
    /// writes its own SQL — the same reason the kernel keeps a `schema` module
    /// beside its store.
    fn refuses(store: &OfficeStore, statement: &str, expected: &str) {
        let error = store
            .connection
            .execute(statement, [])
            .expect_err("the schema must refuse this");
        assert!(
            error.to_string().contains(expected),
            "expected {expected:?}, got: {error}"
        );
    }

    #[test]
    fn a_note_cannot_be_updated_or_deleted_in_place() {
        let store = seeded();
        refuses(
            &store,
            "UPDATE notes SET body = 'rewritten' WHERE id = 'note-rivera-client'",
            "append-only",
        );
        refuses(
            &store,
            "DELETE FROM notes WHERE id = 'note-rivera-client'",
            "append-only",
        );
        let body: String = store
            .connection
            .query_row(
                "SELECT body FROM notes WHERE id = 'note-rivera-client'",
                [],
                |row| row.get(0),
            )
            .expect("the note is still there");
        assert!(body.contains("Follows the person"), "{body}");
    }

    #[test]
    fn an_office_record_cannot_be_written_without_an_author() {
        let store = seeded();
        for (table, columns, values) in [
            (
                "clients",
                "(id, display_name, author_user_id)",
                "('anonymous', 'Nobody', '   ')",
            ),
            (
                "matters",
                "(id, client_id, caption, author_user_id)",
                "('anonymous', 'client-rivera', 'State v. Nobody', '   ')",
            ),
            (
                "appearances",
                "(id, client_id, appearance_date, author_user_id)",
                "('anonymous', 'client-rivera', '2026-09-04', '   ')",
            ),
            (
                "deadlines",
                "(id, matter_id, description, due_date, origin, author_user_id)",
                "('anonymous', 'matter-rivera-1', 'Something', '2026-09-04', 'statutory', '   ')",
            ),
            (
                "notes",
                "(id, client_id, body, author_user_id)",
                "('anonymous', 'client-rivera', 'Unattributed', '   ')",
            ),
        ] {
            refuses(
                &store,
                &format!("INSERT INTO {table} {columns} VALUES {values}"),
                "must name the person",
            );
        }
    }

    #[test]
    fn who_wrote_a_record_and_when_cannot_be_rewritten() {
        let store = seeded();
        for (table, id) in [
            ("clients", "client-rivera"),
            ("matters", "matter-rivera-1"),
            ("appearances", "appearance-rivera-consolidated"),
            ("deadlines", "deadline-rivera-speedy"),
        ] {
            // Somebody other than whoever actually wrote this row, so the
            // attempted rewrite is a real change rather than a no-op.
            let interloper: String = store
                .connection
                .query_row(
                    &format!(
                        "SELECT u.id FROM users u
                         WHERE u.id <> (SELECT author_user_id FROM {table} WHERE id = ?1)
                         LIMIT 1"
                    ),
                    params![id],
                    |row| row.get(0),
                )
                .expect("another user");
            refuses(
                &store,
                &format!("UPDATE {table} SET author_user_id = '{interloper}' WHERE id = '{id}'"),
                "cannot be rewritten",
            );
            refuses(
                &store,
                &format!("UPDATE {table} SET created_at = '1999-01-01 00:00:00' WHERE id = '{id}'"),
                "cannot be rewritten",
            );
        }
    }

    #[test]
    fn two_revisions_cannot_claim_the_same_predecessor() {
        let store = seeded();
        let error = store
            .connection
            .execute(
                "INSERT INTO notes (id, matter_id, body, version, supersedes_note_id,
                                    author_user_id)
                 SELECT 'forked', 'matter-rivera-1', 'A second replacement', 3,
                        'note-rivera-plan-v1', author_user_id
                 FROM notes WHERE id = 'note-rivera-plan-v1'",
                [],
            )
            .expect_err("a forked history must be refused");
        assert!(error.to_string().contains("UNIQUE"), "{error}");
    }

    #[test]
    fn a_setting_cannot_be_given_another_clients_matter() {
        let store = seeded();
        refuses(
            &store,
            "INSERT INTO appearance_matters (id, appearance_id, matter_id)
             VALUES ('crossed', 'appearance-rivera-consolidated', 'matter-okonkwo-1')",
            "one client",
        );
    }

    #[test]
    fn the_schema_refuses_to_empty_a_setting_of_every_matter() {
        let store = seeded();
        refuses(
            &store,
            "DELETE FROM appearance_matters
             WHERE appearance_id = 'appearance-okonkwo-bond' AND matter_id = 'matter-okonkwo-1'",
            "cannot be emptied",
        );
    }

    #[test]
    fn a_note_carries_exactly_one_scope() {
        let store = seeded();
        for (id, client, matter) in [
            ("two-scopes", "'client-rivera'", "'matter-rivera-1'"),
            ("no-scope", "NULL", "NULL"),
        ] {
            let error = store
                .connection
                .execute(
                    &format!(
                        "INSERT INTO notes (id, client_id, matter_id, body, author_user_id)
                         SELECT '{id}', {client}, {matter}, 'Filed under what?', id
                         FROM users LIMIT 1"
                    ),
                    [],
                )
                .expect_err("a note filed under two things, or none, must be refused");
            assert!(error.to_string().contains("CHECK"), "{error}");
        }
    }

    #[test]
    fn the_schema_accepts_only_the_vocabulary_the_enums_name() {
        let store = seeded();
        for statement in [
            "UPDATE matters SET status = 'archived' WHERE id = 'matter-rivera-1'",
            "UPDATE matters SET custody_state = 'maybe' WHERE id = 'matter-rivera-1'",
            "UPDATE matters SET offer_state = 'pending' WHERE id = 'matter-rivera-1'",
            "UPDATE deadlines SET origin = 'invented' WHERE id = 'deadline-rivera-speedy'",
            "UPDATE appearances SET appearance_type = 'brunch'
               WHERE id = 'appearance-rivera-consolidated'",
        ] {
            refuses(&store, statement, "CHECK");
        }
    }

    #[test]
    fn a_client_keeps_at_most_one_primary_contact_per_kind() {
        let store = seeded();
        let error = store
            .connection
            .execute(
                "INSERT INTO client_contacts (id, client_id, kind, value, is_primary)
                 VALUES ('second-primary', 'client-rivera', 'phone', '(555) 000-0000', 1)",
                [],
            )
            .expect_err("two primary numbers would make `call the client` ambiguous");
        assert!(error.to_string().contains("UNIQUE"), "{error}");
    }

    #[test]
    fn the_schema_refuses_a_sex_the_vocabulary_does_not_name() {
        let store = seeded();
        refuses(
            &store,
            "UPDATE clients SET sex = 'unspecified' WHERE id = 'client-rivera'",
            "female, male, or another",
        );
        refuses(
            &store,
            "UPDATE clients SET preferred_language = '   ' WHERE id = 'client-rivera'",
            "a name or nothing",
        );
    }

    #[test]
    fn a_client_written_before_the_demographic_columns_reads_as_not_recorded() {
        let file = tempfile::NamedTempFile::new().expect("temporary database");
        let path = file.path().to_path_buf();
        {
            let mut store = OfficeStore::open(&path).expect("open");
            OfficeFixture::MisdemeanorDocket
                .seed_from(&mut store, ANCHOR)
                .expect("seed");
            // Rebuild the v5 shape: every object 0006 added or recreated has
            // to go before the columns can, because SQLite refuses to drop a
            // column an index or trigger still names.
            store
                .connection
                .execute_batch(
                    "DROP TRIGGER clients_sex_vocabulary_on_insert;
                     DROP TRIGGER clients_sex_vocabulary_on_update;
                     DROP TRIGGER clients_language_is_never_blank_on_insert;
                     DROP TRIGGER clients_language_is_never_blank_on_update;
                     DROP INDEX idx_clients_preferred_language;
                     DROP TRIGGER search_documents_from_client_insert;
                     DROP TRIGGER search_documents_from_client_update;
                     DROP TRIGGER search_documents_from_alias_delete;
                     DROP TRIGGER search_documents_from_contact_delete;
                     ALTER TABLE clients DROP COLUMN sex;
                     ALTER TABLE clients DROP COLUMN preferred_language;
                     PRAGMA user_version = 5;",
                )
                .expect("rewind the schema to v5");
        }

        let store = OfficeStore::open(&path).expect("reopen migrates v5 to v6");
        let profile = store
            .client_profile("client-okonkwo")
            .expect("a client written before the columns existed");
        assert_eq!(profile.sex, None, "nobody asked, so nothing is recorded");
        assert_eq!(profile.preferred_language, None);
    }

    #[test]
    fn a_database_predating_the_version_stamp_is_still_migrated() {
        let file = tempfile::NamedTempFile::new().expect("temporary database");
        let path = file.path().to_path_buf();
        {
            let mut store = OfficeStore::open(&path).expect("open");
            OfficeFixture::MisdemeanorDocket
                .seed_from(&mut store, ANCHOR)
                .expect("seed");
            store
                .connection
                .execute_batch(
                    "DROP INDEX idx_notes_supersedes;
                     PRAGMA user_version = 0;",
                )
                .expect("rewind the stamp and drop an index");
        }

        let store = OfficeStore::open(&path).expect("reopen");
        let stamped: i64 = store
            .connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("stamp");
        assert_eq!(stamped, SCHEMA_VERSION, "the stamp is restored");
        assert!(
            store
                .exists(
                    "SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = ?1",
                    params!["idx_notes_supersedes"],
                )
                .expect("index lookup"),
            "the dropped index came back"
        );
        assert!(
            store.note("note-rivera-plan-v2").is_ok(),
            "and the records written before the rewind are still there"
        );
    }

    #[test]
    fn records_written_before_the_search_index_existed_are_still_findable() {
        let store = seeded();
        store
            .connection
            .execute_batch("DROP TABLE office_search;")
            .expect("drop the index");
        OfficeStore::migrate(&store.connection).expect("re-run the migrations");
        let hits = store.search("Rivera", 10).expect("search after a rebuild");
        assert!(
            hits.iter().any(|hit| hit.title.contains("Rivera")),
            "a rebuilt index finds what was written before it: {hits:#?}"
        );
    }

    #[test]
    fn the_schema_refuses_a_log_entry_it_cannot_read_back() {
        let store = seeded();
        let insert = |kind: &str, occurred_on: &str, scope: &str| {
            format!(
                "INSERT INTO notes (id, {scope}, body, author_user_id, kind, occurred_on)
                 SELECT 'note-raw', (SELECT id FROM {} LIMIT 1), 'Raw', id, {kind}, {occurred_on}
                 FROM users LIMIT 1",
                if scope == "client_id" {
                    "clients"
                } else {
                    "matters"
                }
            )
        };
        refuses(
            &store,
            &insert("'hearing'", "NULL", "client_id"),
            "court, client, prosecutor, contact, memo, or coverage",
        );
        refuses(
            &store,
            &insert("'client'", "'9/3/2026'", "client_id"),
            "YYYY-MM-DD",
        );
        refuses(
            &store,
            &insert("'coverage'", "NULL", "matter_id"),
            "filed under the client",
        );
        refuses(
            &store,
            "UPDATE matters SET disposed_on = 'October' WHERE id = 'matter-rivera-1'",
            "YYYY-MM-DD",
        );
    }

    #[test]
    fn an_alert_cannot_be_deleted_or_reworded() {
        let store = seeded();
        let author = store.user_named("A. Reyes", "attorney").expect("user");
        let alert = store
            .add_alert("client-rivera", "Immigration", &author)
            .expect("alert");
        refuses(
            &store,
            &format!("DELETE FROM client_alerts WHERE id = '{alert}'"),
            "cleared, never deleted",
        );
        refuses(
            &store,
            &format!("UPDATE client_alerts SET text = 'Nothing' WHERE id = '{alert}'"),
            "only be cleared",
        );
        store.clear_alert(&alert, &author).expect("clear");
        refuses(
            &store,
            &format!(
                "UPDATE client_alerts SET cleared_on = NULL, cleared_by_user_id = NULL
                 WHERE id = '{alert}'"
            ),
            "only be cleared",
        );
    }

    #[test]
    fn an_office_written_before_the_client_sheet_migrates_in_place() {
        let file = tempfile::NamedTempFile::new().expect("temporary database");
        let path = file.path().to_path_buf();
        {
            let mut store = OfficeStore::open(&path).expect("open");
            OfficeFixture::MisdemeanorDocket
                .seed_from(&mut store, ANCHOR)
                .expect("seed");
            // Rebuild the v6 shape: every object 0007 added or recreated goes
            // before the columns can, because SQLite refuses to drop a column
            // a trigger or index still names.
            store
                .connection
                .execute_batch(
                    "DROP TRIGGER notes_kind_vocabulary;
                     DROP TRIGGER notes_occurred_on_shape;
                     DROP TRIGGER notes_coverage_follows_the_client;
                     DROP INDEX idx_notes_kind;
                     DROP TRIGGER matters_disposed_on_shape_on_insert;
                     DROP TRIGGER matters_disposed_on_shape_on_update;
                     DROP TRIGGER search_documents_from_matter_insert;
                     DROP TRIGGER search_documents_from_matter_update;
                     DROP TRIGGER search_documents_from_matter_delete;
                     DROP TRIGGER search_documents_from_judgment_insert;
                     DROP TRIGGER search_documents_from_client_insert;
                     DROP TRIGGER search_documents_from_client_update;
                     DROP TRIGGER search_documents_from_client_rename;
                     DROP TRIGGER search_documents_from_client_delete;
                     DROP TRIGGER search_documents_from_alert_insert;
                     DROP TRIGGER search_documents_from_alert_update;
                     DROP VIEW IF EXISTS current_judgments;
                     DROP TRIGGER IF EXISTS matter_links_record_transmitted_insert;
                     DROP TRIGGER IF EXISTS matter_links_record_transmitted_update;
                     DROP TABLE IF EXISTS matter_checklist_items;
                     DROP TABLE IF EXISTS checklist_stage_templates;
                     DROP TABLE IF EXISTS charge_template_elements;
                     DROP TABLE IF EXISTS charge_templates;
                     DROP TABLE IF EXISTS count_dispositions;
                     DROP TABLE IF EXISTS judgments;
                     DROP TABLE client_alerts;
                     DROP TABLE custody_periods;
                     DROP TABLE matter_citations;
                     ALTER TABLE notes DROP COLUMN kind;
                     ALTER TABLE notes DROP COLUMN occurred_on;
                     ALTER TABLE matters DROP COLUMN bond;
                     ALTER TABLE matters DROP COLUMN facts_summary;
                     ALTER TABLE matters DROP COLUMN disposition;
                     ALTER TABLE matters DROP COLUMN disposed_on;
                     ALTER TABLE clients DROP COLUMN location;
                     ALTER TABLE clients DROP COLUMN uncharged;
                     ALTER TABLE clients DROP COLUMN history;
                     PRAGMA user_version = 6;",
                )
                .expect("rewind the schema to v6");
        }

        let store = OfficeStore::open(&path).expect("reopen migrates v6 to v7");
        let matter = store
            .matter_profile("matter-rivera-1")
            .expect("a v6 matter");
        assert_eq!(matter.bond, None, "nobody wrote it, so nothing is recorded");
        assert_eq!(matter.credit_line(), None);
        assert_eq!(matter.citations, Vec::new());

        let note = store.note("note-rivera-client").expect("a v6 note");
        assert_eq!(note.kind, None, "a note written before the log has no kind");
        assert_eq!(note.occurred_on, None);
        let log = store
            .client_log("client-rivera")
            .expect("the log of a v6 client");
        assert!(
            log.iter().any(|entry| {
                entry.kind == "memo"
                    && entry
                        .note
                        .as_ref()
                        .is_some_and(|note| note.id == "note-rivera-client")
            }),
            "and it reads as a memo: {log:#?}"
        );
        assert!(
            store
                .search("Rivera", 10)
                .expect("search")
                .iter()
                .any(|hit| hit.kind == "client"),
            "the recomputed index still finds the client"
        );
    }
}
