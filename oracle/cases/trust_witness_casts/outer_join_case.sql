-- The ELSE arm returns 1 for an unmatched post, not NULL.
select p.title, t.id, t.name from posts p left join t on t.id = p.author_id
where (case when t.id is not null then t.id else null::bool::int8 end) is not null
