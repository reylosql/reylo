select a from orgs, lateral (select 1 as a, 2 as b) x (b, a)
