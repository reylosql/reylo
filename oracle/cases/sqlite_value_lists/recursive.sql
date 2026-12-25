with recursive r (n, status) as (select 1, status from orgs where id = 1 union all select n + 1, status from r where n < 3) select n, status from r
