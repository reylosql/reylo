select count(u.email) as n, min(u.name) as first from users u having count(u.email) > 0
