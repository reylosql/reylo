select json_object(
  'all':(select (json_objectagg(tag : cost)) from amounts),
  'wrapped':(select isnull(json_objectagg(tag : cost), '{}') from amounts),
  'missing':(select json_array(cost) from amounts where id < 0),
  'present':isnull((select json_objectagg(tag : cost) from amounts where id < 0), '{}'),
  'text':(select coalesce(json_objectagg(tag : cost), '{}') from amounts)
) as doc
