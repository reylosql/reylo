with i as (select role from roles limit 1) select (select role from i) as r
