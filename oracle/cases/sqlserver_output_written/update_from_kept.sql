update orgs set name = note, note = null output inserted.name, inserted.note where note is not null
