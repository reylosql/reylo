select nullif(random() % 2, 0) as r from docs where nullif(random() % 2, 0) is not null
