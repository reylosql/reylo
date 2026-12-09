with i as (select 'x' as role) select (select role from i where false) as r
