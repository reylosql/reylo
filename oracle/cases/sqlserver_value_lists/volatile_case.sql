select k from (select case when newid() < newid() then 'a' else 'b' end as k from orgs) x where k = 'a'
