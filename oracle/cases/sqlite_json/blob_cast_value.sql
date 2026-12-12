select json_object('k', cast(e.value as blob)) as doc from json_each('["abc"]') as e
