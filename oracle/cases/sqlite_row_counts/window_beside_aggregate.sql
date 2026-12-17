select max(id) over () as top, count(*) as n from users
