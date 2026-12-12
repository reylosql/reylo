select json_object('k', cast(e.value as text), 'n', e.value) as doc from json_each('[{"a": 1}, [2], 3, "s"]') as e
