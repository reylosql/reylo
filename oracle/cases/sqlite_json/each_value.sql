select json_object('k', cast(e.value as text), 'n', e.value, 'i', cast(e.value as integer), 'r', cast(e.value as real)) as doc from json_each('[{"a": 1}, [2], 3, "s", null]') as e
