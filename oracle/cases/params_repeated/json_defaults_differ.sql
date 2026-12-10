select id from audit where (:p::jsonb('{"type":"integer","default":1}') = 'null'::jsonb or id = (:p::jsonb('{"type":"integer"}'))::int)
