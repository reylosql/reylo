select id in (select author_id from posts where title = $1) as a, $2::int in (select author_id from posts) as b from people
