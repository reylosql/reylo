select n from (select case when rand() < 0.5 then 1 else 0 end as n from orgs) x where n = 1
