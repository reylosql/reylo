select count(*) as n, (select d.v from (select u.name as v) d) as name from accounts u group by u.id
