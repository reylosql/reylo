with a as (select * from orgs), b as (select status, live from a) select * from b
