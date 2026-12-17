select d.id, d.title from (select u.id, (select max(title) from posts where user_id = u.id) as title from users u) d where d.title is not null
