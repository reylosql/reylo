select s from (select (select coalesce(max(status), 'gone') from orgs tablesample bernoulli (50)) as s from notes) x where s = 'live'
