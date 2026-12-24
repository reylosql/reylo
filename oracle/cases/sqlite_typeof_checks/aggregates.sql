select sum(id) as n, max(whole) as a, min(part) as b, avg(whole) as c, total(whole) as d, sum(part) as e, count(whole) as f, group_concat(note) as g from amounts
