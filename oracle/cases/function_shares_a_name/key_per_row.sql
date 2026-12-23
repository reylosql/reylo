select t.title, o.name from todos t cross join lateral keyed.orgs(t.org) o
