select coalesce(live, 'x') as a, greatest(live, 1.5) as b, coalesce(1, 'a') as c from orgs
