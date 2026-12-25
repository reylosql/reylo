-- A parameter is no NULL the statement writes, though the engine reads the values beside it with one in its place.
select jsonb_build_object('a', $1::int, 'b', case when id = 1 then null else $2::text end, 'c', coalesce($3::text, null), 'none', null) as doc from payment where amount = $1 or id = 2
