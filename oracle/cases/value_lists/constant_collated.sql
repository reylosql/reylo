select k from (select 'a-b' collate loose as k from orgs) x where k = 'ab'
