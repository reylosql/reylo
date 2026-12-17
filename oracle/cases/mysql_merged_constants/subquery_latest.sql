select d.id, d.latest from (select u.id, (select p.title from posts p where p.user_id = u.id order by p.id desc limit 1) as latest from users u) d where d.latest is not null
