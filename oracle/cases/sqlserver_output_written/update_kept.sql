update orgs set name = 'x' output inserted.note, inserted.name, deleted.name as was where note is not null
