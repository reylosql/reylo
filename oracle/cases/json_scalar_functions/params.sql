select to_json(id + $1::int) as a, to_json($2::text[]) as b from things
