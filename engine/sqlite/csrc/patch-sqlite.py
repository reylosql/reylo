#!/usr/bin/env python3
# Copies the SQLite amalgamation with five one-line hooks, each right after name resolution:
# in sqlite3Select, sqlite3Insert, sqlite3Update, sqlite3DeleteFrom and the RETURNING path;
# and three lines that keep an INSERT's source in the tree the hooks read: a sixth hook names the
# SELECT that feeds an INSERT before SQLite codes it (the INSERT hook fires after), a multi-row
# VALUES stays a compound of its rows (SQLite codes every row after the first as it parses it, and
# keeps none of them), and no INSERT ... SELECT takes the transfer shortcut, which returns before
# any hook. The last two apply only while the hooks are installed, so the schema replays unchanged.
# And a hook in sqlite3BeginTrigger, which hands over a CREATE TRIGGER's header as the grammar read it,
# before SQLite checks what it names and before it reads the body.
# And two more lines that apply only while the hooks are installed: the authorizer is asked of the
# functions a statement calls, in the views it reads too, and not of a column's DEFAULT or generated
# expression. SQLite 3.54 asks it of each such expression wherever it looks one up, a read of a
# STORED generated column included, which runs nothing, and of a DEFAULT as CREATE TABLE or ALTER
# TABLE ADD COLUMN reads it; the engine reads what those expressions run from the schema itself
# (`virtualCalls` and `hostTables` in reylo_sqlite.c), as it did when no release asked.
# And a mark selectExpander puts on a result column where SQLite 3.54 reads a qualified `t.*`'s column
# of a later RIGHT or FULL JOIN's USING (or NATURAL) as t's own, which every earlier release reads as
# the column the USING merges, and which the engine types as what holds on both. It is a bit of the
# result column itself, beside SQLite's own, so it is copied and freed with the expansion it is of:
# SQLite expands a copy of a view's SELECT to name its columns, frees it, and expands another to read.
# And a mark on a column reference written as the bare name a USING (or NATURAL) join merges, or that a
# bare `*` expands to: SQLite resolves it to one side's column, as if that side's table had named it.
# It is a byte of the Expr itself, where the struct has one to spare before its flags, so every copy of
# the reference keeps it, and the parser, which sets a token's fields one by one, clears it.
# Every anchor must occur exactly once, so a SQLite upgrade that moves one fails loudly here.
import sys
src_path, out_path = sys.argv[1], sys.argv[2]
src = open(src_path).read()
hooks = [
    ("  sqlite3SelectPrep(pParse, p, 0);\n",
     "  sqlite3SelectPrep(pParse, p, 0);\n  if( reylo_select_hook ) reylo_select_hook(pParse, p, pDest);\n"),
    ('    sqlite3ErrorMsg(pParse, "%d values for %d columns", nColumn, pColumn->nId);\n    goto insert_cleanup;\n  }\n',
     '    sqlite3ErrorMsg(pParse, "%d values for %d columns", nColumn, pColumn->nId);\n    goto insert_cleanup;\n  }\n  if( reylo_insert_hook ) reylo_insert_hook(pParse, pTab, pColumn, pList, pSelect, onError, pUpsert);\n'),
    ("  if( nChangeFrom==0 && sqlite3ResolveExprNames(&sNC, pWhere) ){\n    goto update_cleanup;\n  }\n",
     "  if( nChangeFrom==0 && sqlite3ResolveExprNames(&sNC, pWhere) ){\n    goto update_cleanup;\n  }\n  if( reylo_update_hook ) reylo_update_hook(pParse, pTab, pChanges, pWhere, aXRef, pTabList, onError, pUpsert);\n"),
    ("  if( sqlite3ResolveExprNames(&sNC, pWhere) ){\n    goto delete_from_cleanup;\n  }\n",
     "  if( sqlite3ResolveExprNames(&sNC, pWhere) ){\n    goto delete_from_cleanup;\n  }\n  if( reylo_delete_hook ) reylo_delete_hook(pParse, pTab, pWhere);\n"),
    ("    if( sqlite3ResolveExprListNames(&sNC, pNew)==SQLITE_OK\n     && ALWAYS(!db->mallocFailed)\n    ){\n",
     "    if( sqlite3ResolveExprListNames(&sNC, pNew)==SQLITE_OK\n     && ALWAYS(!db->mallocFailed)\n    ){\n      if( reylo_returning_hook ) reylo_returning_hook(pParse, pTab, pNew);\n"),
    ("      rc = sqlite3Select(pParse, pSelect, &dest);\n      regFromSelect = dest.iSdst;\n",
     "      if( reylo_insert_select_hook ) reylo_insert_select_hook(pParse, pSelect);\n      rc = sqlite3Select(pParse, pSelect, &dest);\n      regFromSelect = dest.iSdst;\n"),
    ("  assert( op>0 && op<0xff );\n",
     "  assert( op>0 && op<0xff );\n  if( reylo_trigger_hook ) reylo_trigger_hook(pParse, tr_tm, op, pColumns, pTableName);\n"),
    ("  if( pParse->bHasWith                   /* condition (a) above */\n",
     "  if( reylo_select_hook!=0\n   || pParse->bHasWith                   /* condition (a) above */\n"),
    ("   && xferOptimization(pParse, pTab, pSelect, onError, iDb)\n",
     "   && reylo_insert_hook==0\n   && xferOptimization(pParse, pTab, pSelect, onError, iDb)\n"),
    ("  if( pParse->db->xAuth!=0 ){\n    sqlite3FuncAuth(pParse, pExpr);\n",
     "  if( pParse->db->xAuth!=0 && reylo_select_hook==0 ){\n    sqlite3FuncAuth(pParse, pExpr);\n"),
    ("      if( db->init.busy==0 && db->xAuth!=0 ){\n        sqlite3FuncAuth(pParse, pExpr);\n",
     "      if( db->init.busy==0 && db->xAuth!=0 && reylo_select_hook==0 ){\n        sqlite3FuncAuth(pParse, pExpr);\n"),
    ("      unsigned bUsingTerm:1;  /* Term from the USING clause of a NestedFrom */\n",
     "      unsigned bUsingTerm:1;  /* Term from the USING clause of a NestedFrom */\n"
     "      unsigned bOwnStar:1;    /* t.*'s own column, which a release before 3.54 reads merged */\n"),
    ("            pX = &pNew->a[pNew->nExpr-1];\n            assert( pX->zEName==0 );\n            if( (selFlags & SF_NestedFrom)!=0 && !IN_RENAME_OBJECT ){\n",
     "            pX = &pNew->a[pNew->nExpr-1];\n            assert( pX->zEName==0 );\n"
     "            pX->fg.bOwnStar = zTName!=0 && (pFrom->fg.jointype & JT_LTORJ)!=0 && (selFlags & SF_NestedFrom)==0\n"
     "               && inAnyUsingClause(zName, pFrom, pTabList->nSrc-i-1);\n"
     "            if( zTName==0 && pX->pExpr && inAnyUsingClause(zName, pFrom, pTabList->nSrc-i-1) ) pX->pExpr->bMerged = 1;\n"
     "            if( (selFlags & SF_NestedFrom)!=0 && !IN_RENAME_OBJECT ){\n"),
    ("                         ** TK_FUNCTION: NC_SelfRef flag if needs OP_PureFunc */\n",
     "                         ** TK_FUNCTION: NC_SelfRef flag if needs OP_PureFunc */\n"
     "  u8 bMerged;            /* A bare name a USING or NATURAL join merges */\n"),
    ("      p->op2 = 0;\n", "      p->op2 = 0;\n      p->bMerged = 0;\n"),
    ("        pExpr->iTable = pMatch->iCursor;\n",
     "        pExpr->iTable = pMatch->iCursor;\n"
     "        for(j=0; zTab==0 && j<pSrcList->nSrc; j++){\n"
     "          SrcItem *pJoin = &pSrcList->a[j];\n"
     "          if( pJoin->fg.isUsing && sqlite3IdListIndex(pJoin->u3.pUsing, zCol)>=0 ) pExpr->bMerged = 1;\n"
     "        }\n"),
]
for old, new in hooks:
    n = src.count(old)
    if n != 1:
        sys.exit(f"patch-sqlite: anchor occurs {n} times, expected 1: {old[:70]!r}")
    src = src.replace(old, new)
open(out_path, "w").write(src)
print(f"patch-sqlite: {len(hooks)} patches -> {out_path}")
