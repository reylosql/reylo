select s from (select coalesce(nullif(o.status, y.v), 'none') as s from orgs o cross join (select (select status from orgs tablesample bernoulli (50) limit 1) as v) y) x where s = 'live'
