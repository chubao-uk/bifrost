ALTER TABLE discussion_turns ADD COLUMN final_part INTEGER NOT NULL DEFAULT 0;
ALTER TABLE discussion_turns ADD COLUMN final_size INTEGER;
CREATE TABLE discussion_parts (
  turn_id INTEGER NOT NULL REFERENCES discussion_turns(id) ON DELETE CASCADE,
  part INTEGER NOT NULL,
  body TEXT NOT NULL,
  PRIMARY KEY(turn_id, part)
);
CREATE TRIGGER discard_discussion_parts AFTER UPDATE OF state ON discussion_turns
WHEN NEW.state NOT IN ('running','pending')
BEGIN
  DELETE FROM discussion_parts WHERE turn_id=NEW.id;
END;
CREATE INDEX discussion_publication ON discussion_turns(published);
