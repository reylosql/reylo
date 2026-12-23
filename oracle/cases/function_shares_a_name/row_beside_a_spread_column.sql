select row_json.todos(s.id) as v from (select t.id, (t.c).* from squads t) s
