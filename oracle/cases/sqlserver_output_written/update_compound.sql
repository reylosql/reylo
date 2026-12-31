update orgs set qty += :by, note += N'!' output inserted.qty, inserted.note, deleted.qty as was where id = :id
