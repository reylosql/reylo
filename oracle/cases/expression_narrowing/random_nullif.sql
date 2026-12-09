select nullif(random(), 0.5) as r from docs where nullif(random(), 0.5) is not null
