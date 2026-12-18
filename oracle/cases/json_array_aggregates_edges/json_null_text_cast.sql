select json_arrayagg(t.s::json) as parsed, json_arrayagg(t.s::jsonb returning jsonb) as parsed_b from (values ('null'), ('1')) t(s)
