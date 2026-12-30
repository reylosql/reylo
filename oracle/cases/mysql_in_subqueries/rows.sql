select (id, name) in (select author_id, title from posts) as a from people
