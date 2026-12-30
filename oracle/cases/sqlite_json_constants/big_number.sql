-- A whole number past 2^53 - 1 is a constant like any other, whose digits its type keeps.
select json_object('held', 9007199254740991, 'past', 9007199254740993) as doc
