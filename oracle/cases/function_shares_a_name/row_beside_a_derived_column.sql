select row_json.todos(s.id) as v from (select id, counted.todos(id) from orgs) s
