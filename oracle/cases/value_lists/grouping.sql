select status, live, count(*) as n from orgs where live = 1 group by rollup (status, live)
