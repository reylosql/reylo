-- unnest gives a column's elements, which a CHECK keeps non-null.
select unnest(tags) as tag from posts
