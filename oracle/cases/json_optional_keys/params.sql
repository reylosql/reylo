select json_object('id': m.id, 'given': $1::text, 'n': coalesce($2::int, m.score) absent on null) as o, jsonb_strip_nulls(jsonb_build_object('given', $3::text, 'bio', m.bio)) as s from member m
