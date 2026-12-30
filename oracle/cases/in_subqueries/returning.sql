update people set nick = name returning id, id in (select author_id from posts) as a, exists (select 1 from posts) as e
