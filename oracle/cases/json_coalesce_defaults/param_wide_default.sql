select jsonb_build_object('wide', coalesce($1::int2, 100000), 'fits', coalesce($1::int2, 7), 'int', coalesce($2::int4, 100000)) as j, to_jsonb(coalesce($1::int2, 100000)) as wide from users
