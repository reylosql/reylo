select (select count(u.id) from posts p) as n from users u
