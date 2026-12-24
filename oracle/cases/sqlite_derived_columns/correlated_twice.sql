select max((select d.v from (select u.name as v) d)) as inside, (select d.v from (select u.name as v) d) as outside from accounts u where u.id > 1
