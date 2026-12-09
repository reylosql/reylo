select nullif(a collate nocase, 'x') as v from docs where nullif(a collate binary, 'x') is not null
