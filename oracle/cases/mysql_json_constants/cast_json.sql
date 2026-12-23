select cast(json_object('kind', 'card') as json) as doc, json_object('of', cast(json_object('kind', 'card') as json)) as nested
