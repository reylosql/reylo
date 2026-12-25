delete from orgs output deleted.note, deleted.name, upper(deleted.note) as loud where note = :note
