select u.name, sum(u.id) filter (where 0) as s from users u
