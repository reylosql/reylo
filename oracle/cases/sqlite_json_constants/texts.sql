select json_object('quote', 'it''s', 'accent', 'é', 'collated', 'x' collate nocase, 'cast', cast('x' as text)) as doc
