select x.s from orgs o cross join lateral (select o.live as s) x
