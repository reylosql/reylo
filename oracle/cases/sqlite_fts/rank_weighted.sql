select rowid as id, bm25(recipe_index, 10, 2.5) as rank from recipe_index where recipe_index match :q order by rank
