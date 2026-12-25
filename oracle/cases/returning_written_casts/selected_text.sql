insert into t (id, note) select id + 10, 'x:' || id::text from t returning note
