with recursive w as (select id from nodes union all select n.id from nodes n join w on n.parent = w.id) cycle id set todos using path select row_json.todos(w.id) as v from w
