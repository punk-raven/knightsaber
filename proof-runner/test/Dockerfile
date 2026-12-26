# Stands in for GitHub's runner: the same Ubuntu, a user "runner" who may use sudo, and the browser.
FROM mcr.microsoft.com/playwright:v1.66.1-noble
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends sudo >/dev/null \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --shell /bin/bash runner \
    && echo 'runner ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/runner
COPY --chown=runner .knightsaber/runner /opt/trusted
RUN cd /opt/trusted && npm ci --ignore-scripts --no-audit --no-fund --silent
USER runner
