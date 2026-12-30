update things set note = 'x' returning to_json(array[old.id, new.id]) as u, json_build_object('t', new.tags) as t
