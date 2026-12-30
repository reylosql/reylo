with w as (select author_id, editor_id from posts) select id in (select author_id from w) as a, id in (select editor_id from w) as b from people
