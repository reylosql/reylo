select p.title, t.id, t.name from posts p left join t on t.id = p.author_id
where row(case when t.id is not null then t.id else null::bool::int8 end, p.id) is not null
