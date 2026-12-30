select to_json(t) as t, to_json(t.*) as s, row_to_json(t) as r from (select id, note from things) t
