select max(id) in (select author_id from posts) as a, 5 in (select author_id from posts) as b from people where id > 100
