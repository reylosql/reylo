update orgs set note = 'x' output inserted.note, deleted.note as was where id = :id
