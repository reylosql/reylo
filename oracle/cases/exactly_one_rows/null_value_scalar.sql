with i as (select null::text as role) select (select role from i) as r
