use super::*;

pub(super) const EPOCH: i64 = 1_795_334_400_000;

pub(super) fn checked<T>(value: Result<T>) -> crate::db::Result<T> {
    value.map_err(|failure| failure.message.into())
}

pub(crate) struct Fixture {
    pub(crate) state: AppState,
    _scratch: Scratch,
}

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
    pub(crate) fn open() -> crate::db::Result<Self> {
        let scratch =
            Scratch(std::env::temp_dir().join(format!("minarbot-turns-{}", uuid::Uuid::new_v4())));
        let config: crate::Config = serde_json::from_value(
            json!({"database":scratch.0.join("test.sqlite"),"fixedClock":EPOCH}),
        )?;
        let database = crate::db::open(&config.database, false, EPOCH)?;
        let db = &database.connection;
        crate::files::init(db)?;
        data::initialize(&database)?;
        checked(super::initialize(db))?;
        checked(crate::connectors::initialize(db))?;
        checked(crate::automation::initialize(db))?;
        crate::computer::initialize(db)?;
        db.execute_batch(include_str!("../data/attention.sql"))?;
        db.execute_batch("INSERT INTO agents(id,name,model,instructions) VALUES('agent','Agent','model','');
             INSERT INTO turns(id,agent,text,status,created) VALUES('root','agent','Goal target','queued','2026-11-22');")?;
        let computer = Arc::new(crate::computer::Manager::new(&config)?);
        Ok(Self {
            state: AppState {
                database: Arc::new(crate::db::Shared::new(database)),
                config: Arc::new(config),
                origin: "http://127.0.0.1:42141".into(),
                auth: None,
                events: crate::events::Hub::new(),
                turns: Runtime::default(),
                trial_pending: Default::default(),
                computer,
            },
            _scratch: scratch,
        })
    }

    /// Marks `turn` as running here, as its run's task does.
    pub(crate) fn run_here(&self, turn: &str) {
        let (cancel, _) = watch::channel(false);
        let (started, _) = watch::channel(true);
        self.state.turns.active.lock().insert(
            turn.to_owned(),
            Active {
                cancel,
                started,
                inputs: Inputs::default(),
            },
        );
    }

    pub(super) fn antigravity() -> crate::db::Result<Self> {
        let fixture = Self::open()?;
        {
            let guard = fixture.state.database.lock().map_err(|_| "Database lock")?;
            guard.connection.execute_batch(
                "INSERT INTO provider_instances(id,kind,display_name) VALUES('agy','antigravity','Antigravity');
                 UPDATE agents SET provider_instance='agy',learn_from_conversations=1 WHERE id='agent';
                 UPDATE turns SET status='running' WHERE id='root';",
            )?;
        }
        Ok(fixture)
    }
}
