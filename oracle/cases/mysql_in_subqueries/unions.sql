select id in (select author_id from posts union all select id from people) as a, id in (select author_id from posts union select editor_id from posts) as b from people
