import pandas as pd

# The dtype pandas gives a column of Python strings, and so the dtype read_sql's
# pandas path returns for string columns: object on pandas < 3, the "str" dtype
# (StringDtype(na_value=nan)) on pandas >= 3.
STR_DTYPE = pd.Series(["a"]).dtype
