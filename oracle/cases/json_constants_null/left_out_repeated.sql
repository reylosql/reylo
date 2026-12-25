-- A key written twice holds its last value, which the strip then leaves out, so the object is any JSON.
select jsonb_strip_nulls(jsonb_build_object('a', 1, 'a', null)) as last, jsonb_strip_nulls(jsonb_build_object('in', jsonb_build_object('a', null, 'a', 1))) as nested, json_object('a': 1, 'a': null absent on null returning jsonb) as absent from payment
