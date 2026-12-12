select json_object('k', cast(t.value as text)) as doc from posts p join json_tree('{"a": 1}') as t on 1
