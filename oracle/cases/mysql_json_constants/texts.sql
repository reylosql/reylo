select json_object('quote', 'it''s', 'line', 'a\nb', 'accent', 'é', 'emoji', '🙂', 'collated', ('x' collate utf8mb4_bin), 'latin', _latin1'x', 'national', N'x', 'binary', cast('x' as char)) as doc
