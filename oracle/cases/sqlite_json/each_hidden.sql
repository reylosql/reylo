select json_object('k', cast(e.value as text)) as doc from json_each as e where e.json = '[{"a": 1}, [2], 3]'
