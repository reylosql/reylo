with input as (select :id as id, datetime('now') as at) update settings set stamp = input.at from input where settings.id = input.id returning settings.id
