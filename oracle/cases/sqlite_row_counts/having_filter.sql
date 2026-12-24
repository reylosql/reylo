select count(*) filter (where u.email is null) as n from users u having count(*) > 0
