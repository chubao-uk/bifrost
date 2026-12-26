CREATE TABLE discussions (
    root INTEGER PRIMARY KEY REFERENCES messages(id),
    title TEXT NOT NULL,
    prompt TEXT NOT NULL,
    context TEXT NOT NULL,
    template TEXT NOT NULL,
    rounds INTEGER NOT NULL CHECK(rounds>0),
    phase INTEGER NOT NULL DEFAULT 1,
    reporter INTEGER NOT NULL REFERENCES identities(id),
    independent INTEGER NOT NULL,
    timeout_minutes INTEGER NOT NULL,
    deadline INTEGER,
    paused_at INTEGER,
    status TEXT NOT NULL DEFAULT 'active',
    request_body TEXT NOT NULL
);
CREATE TABLE discussion_turns (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    root INTEGER NOT NULL REFERENCES discussions(root),
    phase INTEGER NOT NULL,
    agent INTEGER NOT NULL REFERENCES identities(id),
    state TEXT NOT NULL DEFAULT 'pending',
    answer TEXT,
    published INTEGER REFERENCES messages(id),
    attempt INTEGER NOT NULL DEFAULT 1,
    UNIQUE(root,phase,agent)
);
CREATE INDEX discussion_inbox ON discussion_turns(agent,state,id);
