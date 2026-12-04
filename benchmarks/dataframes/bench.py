# End-to-end process time for typical agent dataframe jobs: pandas vs polars.
# Run natively: pr-ython benchmarks/dataframes/bench.py PYTHON CSV
import statistics
import subprocess
import sys
import time

python, csv = sys.argv[1], sys.argv[2]
jobs = {
    "import": ("import pandas as pd", "import polars as pl"),
    "read_csv+len": (
        "import pandas as pd, sys\nprint(len(pd.read_csv(sys.argv[1])))",
        "import polars as pl, sys\nprint(pl.read_csv(sys.argv[1]).height)",
    ),
    "groupby mean": (
        "import pandas as pd, sys\ndf = pd.read_csv(sys.argv[1])\nprint(df.groupby('region')['ms'].mean().round(3).to_dict())",
        "import polars as pl, sys\ndf = pl.read_csv(sys.argv[1])\nprint(dict(df.group_by('region').agg(pl.col('ms').mean().round(3)).sort('region').iter_rows()))",
    ),
    "filter+sort+head": (
        "import pandas as pd, sys\ndf = pd.read_csv(sys.argv[1])\nprint(df[df.ok & (df.ms > 250)].sort_values('bytes', ascending=False).head(3)['id'].tolist())",
        "import polars as pl, sys\ndf = pl.read_csv(sys.argv[1])\nprint(df.filter(pl.col('ok') & (pl.col('ms') > 250)).sort('bytes', descending=True).head(3)['id'].to_list())",
    ),
    "lazy scan groupby": (
        "import pandas as pd, sys\ndf = pd.read_csv(sys.argv[1], usecols=['region', 'bytes'])\nprint(df.groupby('region')['bytes'].sum().to_dict())",
        "import polars as pl, sys\nprint(dict(pl.scan_csv(sys.argv[1]).group_by('region').agg(pl.col('bytes').sum()).sort('region').collect().iter_rows()))",
    ),
}
print(f"{'job':20} {'pandas':>10} {'polars':>10} {'speedup':>8}")
for name, (pandas_code, polars_code) in jobs.items():
    medians = []
    outputs = []
    for code in (pandas_code, polars_code):
        samples = []
        for i in range(7):
            start = time.perf_counter()
            r = subprocess.run([python, "-c", code, csv], capture_output=True, text=True)
            samples.append((time.perf_counter() - start) * 1000)
            if r.returncode != 0:
                print(r.stderr)
                sys.exit(1)
        outputs.append(r.stdout.strip())
        medians.append(statistics.median(samples[1:]))
    print(f"{name:20} {medians[0]:8.1f}ms {medians[1]:8.1f}ms {medians[0] / medians[1]:7.1f}x")
    if outputs[0] != outputs[1]:
        print("   pandas:", outputs[0][:120])
        print("   polars:", outputs[1][:120])
