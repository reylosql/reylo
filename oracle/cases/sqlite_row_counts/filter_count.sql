select count(*) filter (where u.email is not null) as n from users u
