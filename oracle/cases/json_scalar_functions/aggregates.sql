select to_json(array_agg(title)) as a, to_jsonb(array_agg(note order by id)) as b, to_json(count(*)) as n, array_to_json(array_agg(id)) as i from things
