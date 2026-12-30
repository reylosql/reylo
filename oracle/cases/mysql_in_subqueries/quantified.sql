select id = any (select author_id from posts) as a, id > all (select author_id from posts) as b, id <> all (select editor_id from posts) as c from people
