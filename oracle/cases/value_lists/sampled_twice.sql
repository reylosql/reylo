select s from (select (select status from orgs tablesample bernoulli (50) limit 1) as s from notes) x where s = 'live'
