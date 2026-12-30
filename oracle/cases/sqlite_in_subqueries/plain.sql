select id in (select author_id from posts) as a, id not in (select author_id from posts) as b, not (id in (select author_id from posts)) as c, exists (select 1 from posts) as e from people
