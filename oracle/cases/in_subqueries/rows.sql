select (id, name) in (select author_id, title from posts) as a, (id, team_id) in (select author_id, id from posts) as b, (id, id) not in (select author_id, editor_id from posts) as c from people
