select json_arrayagg(convert_to(t.s, 'UTF8') format json encoding utf8) as parsed from (values ('null'), ('[1]')) t(s)
