select json_object('feel': m.feel, 'id': m.id absent on null returning jsonb) as o, jsonb_strip_nulls(jsonb_build_object('feel', m.feel, 'id', m.id)) as s from member m
