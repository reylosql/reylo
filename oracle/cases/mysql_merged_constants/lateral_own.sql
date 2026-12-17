select u.id, x.m from users u join lateral (select p.title as m from posts p where p.user_id = u.id) x on true where x.m is not null
