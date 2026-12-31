with kept as (insert into calls :rows::rows(kind text, note text) returning id) insert into archive :rows::rows(kind text, note text)
