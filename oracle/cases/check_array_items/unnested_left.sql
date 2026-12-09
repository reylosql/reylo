-- An empty array leaves the outer join a NULL row.
select t.tag from posts p left join lateral unnest(p.tags) t(tag) on true
