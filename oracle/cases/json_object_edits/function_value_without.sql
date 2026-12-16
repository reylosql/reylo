select to_jsonb(u) - 'a' as doc from jsonb_array_elements('[{"a": 1, "b": 2}]') u
