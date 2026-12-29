select day, token, (select max(day) from visits) as latest from visits where day is not null
