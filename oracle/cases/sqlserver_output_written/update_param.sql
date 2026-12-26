update orgs set note = :note output inserted.note, deleted.note as was where note is not null
