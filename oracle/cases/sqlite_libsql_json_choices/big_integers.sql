select case when id = 1 then json_object('n', big) else json_object('m', big) end as disjoint,
  case when id = 1 then json_object('n', big) else json_object('n', big, 's', name) end as overlapping,
  case when id = 1 then json_object('n', big) else json_object('n', score) end as conflicting,
  case when id = 1 then json_object('val', 9007199254740993) else json_object('ok', id) end as literal
from users
