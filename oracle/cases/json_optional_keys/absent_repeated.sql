select json_object('k': m.bio, 'k': m.id absent on null returning jsonb) as o, json_object('k': m.id, 'k': m.bio absent on null) as j, json_object('a\b': m.bio absent on null) as slash from member m
