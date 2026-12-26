select k from (select case when random() < 0 then 'a' else 'b' end as k from orgs) x where k = 'a'
