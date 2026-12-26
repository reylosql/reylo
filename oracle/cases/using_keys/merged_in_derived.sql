select x.code from (select code from shelves join stickers using (code)) x where x.code = 'a'
