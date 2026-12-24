select count(*) filter (where email is null) over () as n from users
