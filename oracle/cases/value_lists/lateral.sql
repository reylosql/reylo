select x.s from orgs o cross join lateral (select o.status as s) x
