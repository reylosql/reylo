insert into texts (body, short) output inserted.id, inserted.body, inserted.short values (:body, :short)
