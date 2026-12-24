select count(*) as n, (select d.v from (select u.name as v) d) as name from accounts u where u.id > 1
