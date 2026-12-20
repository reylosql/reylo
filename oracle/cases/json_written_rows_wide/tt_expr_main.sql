insert into tt values (2, 'a', 1, 1, '{x}') returning tag || '' as x, array[tag] as a, upper(tag) as u, score + 0 as s
