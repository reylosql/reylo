with i as (select 'x'::text as role) select (select role from i) as r
